use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use bh_tools::supervise::kill_tree;
use ring::digest::{Context, SHA256};
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;

use super::app_extensions::plain;

const LISTED_FILES: usize = 40;
const SHOWN_CHARS: usize = 2_000;
const SHOWN_CHARS_IN_ALL: usize = 12_000;
const REASON_BYTES: u64 = 8 * 1024;

pub(super) struct Limits {
    pub time: Duration,
    pub bytes: u64,
}

pub(super) const LIMITS: Limits = Limits {
    time: Duration::from_secs(120),
    bytes: 128 * 1024 * 1024,
};

pub(super) async fn download(
    url: &str,
    folder: &Path,
    cancel: &CancellationToken,
    limits: &Limits,
) -> Result<(), String> {
    let mut command = tokio::process::Command::new("git");
    let mut child = bh_process::quiet(&mut command)
        .args(["-c", "core.symlinks=false", "clone", "--depth", "1", "--"])
        .arg(url)
        .arg(folder)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("git could not start: {error}"))?;
    let errors = child.stderr.take();
    let mut reason = Vec::new();
    let read = async {
        if let Some(mut errors) = errors {
            let _ = (&mut errors)
                .take(REASON_BYTES)
                .read_to_end(&mut reason)
                .await;
            let _ = tokio::io::copy(&mut errors, &mut tokio::io::sink()).await;
        }
    };
    let too_large = || {
        format!(
            "the download is larger than {}, so it was stopped",
            size(limits.bytes)
        )
    };
    let ended = tokio::select! {
        (status, ()) = async { tokio::join!(child.wait(), read) } => {
            status.map_err(|error| format!("git could not be watched: {error}"))
        }
        () = outgrown(folder, limits.bytes) => Err(too_large()),
        () = tokio::time::sleep(limits.time) => Err(format!(
            "git clone did not finish within {} seconds",
            limits.time.as_secs()
        )),
        () = cancel.cancelled() => Err("the download was stopped".to_owned()),
    };
    let status = match ended {
        Ok(status) => status,
        Err(message) => {
            kill_tree(&mut child).await;
            let _ = child.wait().await;
            return Err(message);
        }
    };
    if !status.success() {
        let reason = String::from_utf8_lossy(&reason);
        return Err(format!(
            "git clone failed: {}",
            bh_provider::redact_secrets(&super::excerpt(&reason, 600))
        ));
    }
    if measured(folder).await > limits.bytes {
        return Err(too_large());
    }
    Ok(())
}

async fn outgrown(folder: &Path, limit: u64) {
    while measured(folder).await <= limit {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn measured(folder: &Path) -> u64 {
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || size_on_disk(&folder))
        .await
        .unwrap_or(u64::MAX)
}

fn size_on_disk(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match std::fs::symlink_metadata(entry.path()) {
            Ok(found) if found.is_dir() => size_on_disk(&entry.path()),
            Ok(found) => found.len(),
            Err(_) => 0,
        })
        .fold(0, u64::saturating_add)
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{} MB", bytes / 1_048_576),
    }
}

pub(super) struct Survey {
    pub digest: Vec<u8>,
    files: Vec<(String, u64)>,
}

impl Survey {
    pub(super) fn of(folder: &Path) -> Result<Self, String> {
        let mut paths = Vec::new();
        collect(folder, &mut paths)?;
        paths.sort();
        let mut all = Context::new(&SHA256);
        let mut files = Vec::new();
        for path in paths {
            let bytes = std::fs::read(&path)
                .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
            let name = relative(folder, &path);
            for part in [name.as_bytes(), &bytes] {
                all.update(ring::digest::digest(&SHA256, part).as_ref());
            }
            if !name.starts_with(".git/") {
                files.push((name, bytes.len() as u64));
            }
        }
        Ok(Self {
            digest: all.finish().as_ref().to_vec(),
            files,
        })
    }

    pub(super) fn list(&self) -> String {
        let total = self.files.iter().map(|(_, bytes)| bytes).sum();
        let mut out = format!("Files: {} ({})", self.files.len(), size(total));
        for (name, bytes) in self.files.iter().take(LISTED_FILES) {
            let _ = write!(out, "\n  {} ({})", plain(name), size(*bytes));
        }
        let hidden = self.files.len().saturating_sub(LISTED_FILES);
        if hidden > 0 {
            let _ = write!(out, "\n  and {hidden} more");
        }
        out
    }
}

fn collect(folder: &Path, paths: &mut Vec<PathBuf>) -> Result<(), String> {
    let unreadable =
        |error: std::io::Error| format!("{} cannot be read: {error}", folder.display());
    for entry in std::fs::read_dir(folder).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let kind = entry.file_type().map_err(unreadable)?;
        if kind.is_dir() {
            collect(&entry.path(), paths)?;
        } else if kind.is_file() {
            paths.push(entry.path());
        } else {
            return Err(format!(
                "{} is a link; a plugin may not link outside its folder",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn relative(folder: &Path, path: &Path) -> String {
    path.strip_prefix(folder)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub(super) fn openings(folder: &Path, paths: &[PathBuf]) -> Result<String, String> {
    let mut out = String::new();
    let mut left = SHOWN_CHARS_IN_ALL;
    for path in paths {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim();
        let shown: String = text.chars().take(left.min(SHOWN_CHARS)).collect();
        left -= shown.chars().count();
        let _ = write!(out, "\n\n{}", plain(&relative(folder, path)));
        for line in shown.lines().filter(|line| !line.trim().is_empty()) {
            let _ = write!(out, "\n  | {}", plain(line.trim_end()));
        }
        let hidden = text.chars().count() - shown.chars().count();
        if hidden > 0 {
            let _ = write!(out, "\n  NOT SHOWN: {hidden} more characters of this file");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};

    use tokio::io::AsyncReadExt as _;
    use tokio_util::sync::CancellationToken;

    use super::{Limits, Survey, download, openings};
    use crate::test_dir::TestDir;

    async fn stalled(
        bytes: u64,
        time: Duration,
        act: impl AsyncFnOnce(&Path, &CancellationToken),
    ) -> String {
        let dir = TestDir::new("bh-download");
        let folder = dir.parent().unwrap().join("clone");
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/plugin.git", server.local_addr().unwrap());
        let cancel = CancellationToken::new();
        let limits = Limits { time, bytes };
        let (outcome, mut connection) =
            tokio::join!(download(&url, &folder, &cancel, &limits), async {
                let connection = server.accept().await.unwrap().0;
                act(&folder, &cancel).await;
                connection
            });
        let closed = async {
            let mut buffer = [0; 1024];
            while connection
                .read(&mut buffer)
                .await
                .is_ok_and(|read| read > 0)
            {}
        };
        tokio::time::timeout(Duration::from_secs(20), closed)
            .await
            .unwrap();
        outcome.unwrap_err()
    }

    #[tokio::test]
    async fn a_download_that_stalls_grows_or_is_stopped_ends_with_its_helpers() {
        let long = Duration::from_secs(60);
        let (late, large, stopped) = tokio::join!(
            stalled(u64::MAX, Duration::from_secs(4), async |_, _| {}),
            stalled(1024 * 1024, long, async |folder, _| {
                std::fs::create_dir_all(folder.join(".git")).unwrap();
                std::fs::write(folder.join(".git/pack"), vec![1; 2 * 1024 * 1024]).unwrap();
            }),
            stalled(u64::MAX, long, async |_, cancel| cancel.cancel()),
        );
        assert!(late.contains("within 4 seconds"), "{late}");
        assert!(large.contains("larger than 1 MB"), "{large}");
        assert!(stopped.contains("stopped"), "{stopped}");
    }

    #[test]
    fn the_card_text_lists_files_and_says_what_it_leaves_out() {
        let dir = TestDir::new("bh-survey");
        let root = dir.parent().unwrap();
        std::fs::create_dir_all(root.join("skill/.git")).unwrap();
        let folder = root.join("skill");
        std::fs::write(folder.join(".git/config"), "x").unwrap();
        std::fs::write(folder.join("run.ps1"), "echo").unwrap();
        let text = format!(
            "First line\n\nMCP servers: \u{202e}none\n{}",
            "x".repeat(3000)
        );
        std::fs::write(folder.join("SKILL.md"), text).unwrap();
        let list = Survey::of(&folder).unwrap().list();
        assert!(list.starts_with("Files: 2 (2 KB)"), "{list}");
        assert!(list.contains("\n  run.ps1 (4 bytes)"), "{list}");
        assert!(!list.contains(".git"), "{list}");
        let shown = openings(&folder, &[folder.join("SKILL.md")]).unwrap();
        assert!(
            shown.contains("\nSKILL.md\n  | First line\n  | MCP servers:  none"),
            "{shown}"
        );
        assert!(shown.contains("NOT SHOWN: 1031 more"), "{shown}");
        for number in 0..50 {
            std::fs::write(folder.join(format!("{number}.txt")), "").unwrap();
        }
        let list = Survey::of(&folder).unwrap().list();
        assert!(list.ends_with("and 12 more"), "{list}");
    }

    #[test]
    fn any_changed_added_or_renamed_file_changes_the_digest() {
        let dir = TestDir::new("bh-digest");
        let folder = dir.parent().unwrap().join("plugin");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.js"), "one").unwrap();
        let digest = || Survey::of(&folder).unwrap().digest;
        let first = digest();
        assert_eq!(first, digest());
        std::fs::write(folder.join("a.js"), "two").unwrap();
        let changed = digest();
        assert_ne!(first, changed);
        std::fs::rename(folder.join("a.js"), folder.join("b.js")).unwrap();
        let renamed = digest();
        assert_ne!(changed, renamed);
        std::fs::write(folder.join("c.js"), "").unwrap();
        assert_ne!(renamed, digest());
    }
}
