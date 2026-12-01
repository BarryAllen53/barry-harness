use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant, SystemTime},
};

const MIN_INTERVAL: Duration = Duration::from_secs(60);
const RUN_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ENTRIES: usize = 20_000;
const SKIPPED: [&str; 6] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "graphify-out",
];
const CODE: [&str; 16] = [
    "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "go", "java", "kt", "cs", "c", "cpp", "h",
    "rb",
];

#[derive(Default)]
struct RunState {
    active: bool,
    last: Option<Instant>,
    watermark: Option<SystemTime>,
}

fn runs() -> &'static Mutex<HashMap<PathBuf, RunState>> {
    static RUNS: OnceLock<Mutex<HashMap<PathBuf, RunState>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct Claim {
    project: PathBuf,
    watermark: Option<SystemTime>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut runs = runs().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(state) = runs.get_mut(&self.project) {
            state.active = false;
        }
    }
}

fn claim(project: &Path) -> Option<Claim> {
    let mut runs = runs().lock().unwrap_or_else(PoisonError::into_inner);
    let state = runs.entry(project.to_path_buf()).or_default();
    if state.active || state.last.is_some_and(|last| last.elapsed() < MIN_INTERVAL) {
        return None;
    }
    state.last = Some(Instant::now());
    state.active = true;
    let watermark = state.watermark;
    Some(Claim {
        project: project.to_path_buf(),
        watermark,
    })
}

fn record(project: &Path, watermark: SystemTime) {
    let mut runs = runs().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(state) = runs.get_mut(project) {
        state.watermark = Some(watermark);
    }
}

pub fn schedule(project: Option<&Path>, enabled: bool) {
    if !enabled {
        return;
    }
    let Some(project) = project else {
        return;
    };
    let project = project.to_path_buf();
    tokio::spawn(async move {
        let Some(claim) = claim(&project) else {
            return;
        };
        let scan = tokio::task::spawn_blocking({
            let project = project.clone();
            let watermark = claim.watermark;
            move || changed(&project, watermark)
        })
        .await
        .unwrap_or(None);
        let Some(newest) = scan else {
            tracing::debug!(project = %project.display(), "the graph is newer than the code");
            return;
        };
        if update(&project).await {
            record(&project, newest);
        }
    });
}

fn changed(project: &Path, watermark: Option<SystemTime>) -> Option<SystemTime> {
    let graph = project.join("graphify-out").join("graph.json");
    let since = std::fs::metadata(&graph)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(|modified| match watermark {
            Some(watermark) => watermark.max(modified),
            None => modified,
        });
    let newest = newest_code(project)?;
    if since.is_some_and(|since| newest <= since) {
        return None;
    }
    Some(newest)
}

fn newest_code(directory: &Path) -> Option<SystemTime> {
    let mut pending = vec![(directory.to_path_buf(), 0_usize)];
    let mut seen = 0_usize;
    let mut newest = None;
    while let Some((current, depth)) = pending.pop() {
        if depth >= 8 || seen >= MAX_ENTRIES {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            seen += 1;
            if seen >= MAX_ENTRIES {
                return newest;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if file_type.is_dir() {
                if SKIPPED.contains(&name.as_ref()) || name.starts_with('.') {
                    continue;
                }
                pending.push((entry.path(), depth + 1));
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let path = entry.path();
            let Some(extension) = path.extension() else {
                continue;
            };
            if !CODE.iter().any(|code| extension.eq_ignore_ascii_case(code)) {
                continue;
            }
            let Ok(modified) = std::fs::metadata(&path).and_then(|metadata| metadata.modified())
            else {
                continue;
            };
            newest = match newest {
                Some(newest) => Some(newest.max(modified)),
                None => Some(modified),
            };
        }
    }
    newest
}

fn program() -> String {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|home| home.join(".local").join("bin").join("graphify.exe"))
        .filter(|path| path.is_file())
        .map_or_else(|| "graphify".to_owned(), |path| path.display().to_string())
}

async fn update(project: &Path) -> bool {
    let mut command = tokio::process::Command::new(program());
    command
        .arg("update")
        .arg(project)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let started = Instant::now();
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(%error, project = %project.display(), "graphify could not start");
            return false;
        }
    };
    match tokio::time::timeout(RUN_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(output)) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let summary = text
                .lines()
                .rfind(|line: &&str| !line.trim().is_empty())
                .unwrap_or_default();
            tracing::info!(
                project = %project.display(),
                elapsed_ms = started.elapsed().as_millis(),
                summary = %summary,
                "the project graph was updated"
            );
            true
        }
        Ok(Ok(output)) => {
            let errors = String::from_utf8_lossy(&output.stderr);
            tracing::warn!(
                project = %project.display(),
                status = %output.status,
                errors = %errors.lines().next_back().unwrap_or_default(),
                "graphify update failed"
            );
            false
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, project = %project.display(), "graphify update failed");
            false
        }
        Err(_) => {
            tracing::warn!(
                project = %project.display(),
                seconds = RUN_TIMEOUT.as_secs(),
                "graphify update timed out"
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        time::{Duration, SystemTime},
    };

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bh-graphify-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn graph(directory: &std::path::Path, newer: bool) {
        std::fs::create_dir_all(directory.join("graphify-out")).unwrap();
        std::fs::write(directory.join("graphify-out/graph.json"), "{}").unwrap();
        if !newer {
            let past = SystemTime::now() - Duration::from_secs(3_600);
            let file = std::fs::File::options()
                .write(true)
                .open(directory.join("graphify-out/graph.json"))
                .unwrap();
            file.set_modified(past).unwrap();
        }
    }

    #[test]
    fn a_missing_graph_counts_as_changed() {
        let directory = scratch("missing");
        std::fs::write(directory.join("a.py"), "x = 1").unwrap();
        assert!(super::changed(&directory, None).is_some());
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn code_newer_than_the_graph_counts_as_changed() {
        let directory = scratch("newer");
        std::fs::write(directory.join("a.rs"), "fn main() {}").unwrap();
        graph(&directory, false);
        assert!(super::changed(&directory, None).is_some());
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn code_older_than_the_graph_is_left_alone() {
        let directory = scratch("older");
        std::fs::write(directory.join("a.py"), "x = 1").unwrap();
        graph(&directory, true);
        assert!(super::changed(&directory, None).is_none());
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_document_change_does_not_trigger_a_code_update() {
        let directory = scratch("docs");
        graph(&directory, false);
        std::fs::write(directory.join("notes.md"), "# notes").unwrap();
        assert!(super::changed(&directory, None).is_none());
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_watermark_at_or_above_the_code_stops_repeated_runs() {
        let directory = scratch("watermark");
        std::fs::write(directory.join("a.py"), "x = 1").unwrap();
        graph(&directory, false);
        let watermark = SystemTime::now() + Duration::from_secs(1);
        assert!(super::changed(&directory, Some(watermark)).is_none());
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_second_claim_for_the_same_project_is_refused() {
        let directory = scratch("claim");
        let first = super::claim(&directory);
        assert!(first.is_some());
        assert!(super::claim(&directory).is_none());
        drop(first);
        assert!(super::claim(&directory).is_none());
        std::fs::remove_dir_all(directory).ok();
    }
}
