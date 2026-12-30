use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub(crate) const MAX_FILES_PER_TURN: usize = 500;
const MANIFEST: &str = "manifest.json";
const MAX_AGE: std::time::Duration = std::time::Duration::from_hours(30 * 24);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    path: String,
    saved: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    files: Vec<Entry>,
}

fn current() -> &'static Mutex<HashMap<String, usize>> {
    static CURRENT: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    CURRENT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn base() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("BarryHarness").join("checkpoints")
}

fn safe(session: &str) -> String {
    session
        .chars()
        .map(|symbol| {
            if symbol.is_ascii_alphanumeric() || matches!(symbol, '-' | '_') {
                symbol
            } else {
                '_'
            }
        })
        .collect()
}

fn session_dir(session: &str) -> PathBuf {
    base().join(safe(session))
}

fn turn_dir(session: &str, index: usize) -> PathBuf {
    session_dir(session).join(index.to_string())
}

fn read_manifest(directory: &Path) -> Manifest {
    std::fs::read_to_string(directory.join(MANIFEST))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_manifest(directory: &Path, manifest: &Manifest) {
    if let Ok(text) = serde_json::to_string(manifest) {
        let _ = std::fs::write(directory.join(MANIFEST), text);
    }
}

pub fn begin(session: &str, index: usize) {
    current()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(session.to_owned(), index);
}

pub(crate) fn active(session: &str) -> Option<usize> {
    current()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session)
        .copied()
}

pub(crate) fn adopt(session: &str, index: usize, files: Vec<(String, Option<Vec<u8>>)>) {
    let directory = turn_dir(session, index);
    if files.is_empty() || std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let mut manifest = read_manifest(&directory);
    for (path, content) in files {
        if manifest.files.len() >= MAX_FILES_PER_TURN {
            break;
        }
        if manifest.files.iter().any(|entry| entry.path == path) {
            continue;
        }
        let saved = match content {
            Some(bytes) => {
                let name = format!("f{}", manifest.files.len());
                if std::fs::write(directory.join(&name), bytes).is_err() {
                    continue;
                }
                Some(name)
            }
            None => None,
        };
        manifest.files.push(Entry { path, saved });
    }
    write_manifest(&directory, &manifest);
}

pub fn tool_paths(name: &str, arguments: &str) -> Vec<String> {
    let args: Value = serde_json::from_str(arguments).unwrap_or_default();
    if args
        .get("dry_run")
        .is_some_and(|value| value == true || value == "true")
    {
        return Vec::new();
    }
    match name {
        "edit_symbol" => ["path", "destination"]
            .iter()
            .filter_map(|key| args[*key].as_str().map(str::to_owned))
            .collect(),
        "lsp_apply_edits" => args["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["path"].as_str().map(str::to_owned))
            .collect(),
        "ast_replace" | "write_file" | "edit_file" | "multi_edit" | "notebook_edit" => args
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .into_iter()
            .collect(),
        "image_convert"
        | "image_crop"
        | "image_resize"
        | "audio_trim"
        | "audio_convert"
        | "audio_record_system"
        | "audio_normalize" => args["output"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .collect(),
        "apply_patch" => {
            let text = ["patch", "input", "diff"]
                .iter()
                .find_map(|key| args.get(*key).and_then(Value::as_str))
                .unwrap_or_default();
            patch_paths(text)
        }
        _ => bh_tools::toolbox_paths(name, &args),
    }
}

fn patch_paths(text: &str) -> Vec<String> {
    const MARKERS: [&str; 4] = [
        "*** Add File:",
        "*** Update File:",
        "*** Delete File:",
        "*** Move to:",
    ];
    let mut paths: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        for marker in MARKERS {
            if let Some(path) = line.strip_prefix(marker) {
                let path = path.trim().to_owned();
                if !path.is_empty() && !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

fn relative_inside(root: &Path, raw: &str) -> Option<PathBuf> {
    let candidate = Path::new(raw);
    if candidate
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    let absolute = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    absolute
        .strip_prefix(root)
        .ok()
        .map(Path::to_path_buf)
        .filter(|relative| !relative.as_os_str().is_empty())
}

pub fn before_tool(session: &str, root: Option<&Path>, name: &str, arguments: &str) {
    let paths = tool_paths(name, arguments);
    let Some(root) = root.filter(|_| !paths.is_empty()) else {
        return;
    };
    let Some(index) = active(session) else {
        return;
    };
    capture(session, root, index, &paths);
}

pub fn capture(session: &str, root: &Path, index: usize, paths: &[String]) {
    let directory = turn_dir(session, index);
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let mut manifest = read_manifest(&directory);
    let mut changed = false;
    for raw in paths {
        if manifest.files.len() >= MAX_FILES_PER_TURN {
            break;
        }
        let Some(relative) = relative_inside(root, raw) else {
            continue;
        };
        let key = relative.to_string_lossy().replace('\\', "/");
        if manifest.files.iter().any(|entry| entry.path == key) {
            continue;
        }
        let Ok(source) = bh_tools::resolve_project_path(root, &key) else {
            continue;
        };
        if bh_tools::ignore_file::refuse(root, &source).is_err() {
            continue;
        }
        let saved = match std::fs::metadata(&source) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_FILE_BYTES => {
                let name = format!("f{}", manifest.files.len());
                if std::fs::copy(&source, directory.join(&name)).is_err() {
                    continue;
                }
                Some(name)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Ok(_) | Err(_) => continue,
        };
        manifest.files.push(Entry { path: key, saved });
        changed = true;
    }
    if changed {
        write_manifest(&directory, &manifest);
    }
}

fn indexes(session: &str) -> Vec<usize> {
    let mut found: Vec<usize> = std::fs::read_dir(session_dir(session))
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    found.sort_unstable();
    found
}

pub fn counts(session: &str) -> HashMap<usize, usize> {
    indexes(session)
        .into_iter()
        .map(|index| (index, read_manifest(&turn_dir(session, index)).files.len()))
        .filter(|(_, files)| *files > 0)
        .collect()
}

fn snapshot_path(directory: &Path, name: &str) -> Option<PathBuf> {
    name.strip_prefix('f')?
        .parse::<usize>()
        .ok()
        .filter(|n| *n < MAX_FILES_PER_TURN)?;
    let path = directory.join(name);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    (metadata.is_file() && metadata.len() <= MAX_FILE_BYTES).then_some(path)
}

pub fn tool(session: &str, root: &Path, name: &str, arguments: &str) -> Result<String, String> {
    if name == "checkpoint_list" {
        return serde_json::to_string(&counts(session)).map_err(|e| e.to_string());
    }
    let args: Value = serde_json::from_str(arguments).map_err(|e| e.to_string())?;
    let raw = args["path"].as_str().ok_or("missing path")?;
    let path = relative_inside(root, raw)
        .ok_or("invalid project path")?
        .to_string_lossy()
        .replace('\\', "/");
    let resolved = bh_tools::resolve_project_path(root, &path).map_err(|e| e.message)?;
    bh_tools::ignore_file::refuse(root, &resolved).map_err(|e| e.message)?;
    let active = || active(session).ok_or("no active checkpoint");
    let turn = if name == "checkpoint_create" {
        let turn = active()?;
        capture(session, root, turn, std::slice::from_ref(&path));
        turn
    } else {
        args["turn"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or("missing turn")?
    };
    let directory = turn_dir(session, turn);
    let entry = read_manifest(&directory)
        .files
        .into_iter()
        .find(|entry| entry.path == path)
        .ok_or("file not captured in this checkpoint")?;
    if name == "checkpoint_create" {
        return Ok(format!("Checkpoint {turn} records {path}."));
    }
    let snapshot = entry
        .saved
        .as_deref()
        .and_then(|file| snapshot_path(&directory, file))
        .ok_or("no saved file at that turn")?;
    let text = std::fs::read_to_string(snapshot).map_err(|e| e.to_string())?;
    let expected = if name == "checkpoint_restore_file" {
        let hash = args["expected_sha256"]
            .as_str()
            .ok_or("preview a restore first")?;
        let index = active()?;
        capture(session, root, index, std::slice::from_ref(&path));
        if !read_manifest(&turn_dir(session, index))
            .files
            .iter()
            .any(|e| e.path == path)
        {
            return Err("cannot back up the current version".into());
        }
        Some(hash)
    } else {
        None
    };
    bh_tools::checkpoint_text(root, &path, &text, expected)
}

pub fn restore(session: &str, root: &Path, from: usize) -> usize {
    let mut restored = 0;
    let mut touched: Vec<String> = Vec::new();
    for index in indexes(session)
        .into_iter()
        .rev()
        .filter(|index| *index >= from)
    {
        let directory = turn_dir(session, index);
        for entry in read_manifest(&directory).files {
            let Ok(target) = bh_tools::resolve_project_path(root, &entry.path) else {
                continue;
            };
            if bh_tools::ignore_file::refuse(root, &target).is_err() {
                continue;
            }
            let outcome = match &entry.saved {
                Some(name) => {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let Some(snapshot) = snapshot_path(&directory, name) else {
                        continue;
                    };
                    std::fs::copy(snapshot, &target).map(|_| ())
                }
                None => match std::fs::remove_file(&target) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                },
            };
            if outcome.is_ok() && !touched.contains(&entry.path) {
                touched.push(entry.path);
                restored += 1;
            }
        }
    }
    restored
}

pub fn forget_from(session: &str, from: usize) {
    for index in indexes(session).into_iter().filter(|index| *index >= from) {
        let _ = std::fs::remove_dir_all(turn_dir(session, index));
    }
}

pub fn prune() {
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(MAX_AGE) else {
        return;
    };
    for entry in std::fs::read_dir(base()).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub fn forget_session(session: &str) {
    if session.is_empty() || safe(session) != session {
        return;
    }
    current()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session);
    let _ = std::fs::remove_dir_all(session_dir(session));
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        before_tool, begin, capture, counts, forget_from, forget_session, patch_paths, restore,
        tool_paths,
    };

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("bh-checkpoint-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn the_paths_a_tool_will_change_are_read_from_its_arguments() {
        assert_eq!(
            tool_paths("write_file", r#"{"path":"a.txt","content":"x"}"#),
            vec!["a.txt"]
        );
        assert_eq!(tool_paths("read_file", r#"{"path":"a.txt"}"#).len(), 0);
        let patch = "*** Begin Patch\n*** Add File: new.txt\n+x\n*** Update File: app.py\n*** Move to: main.py\n*** Delete File: old.txt\n*** End Patch";
        assert_eq!(
            patch_paths(patch),
            vec!["new.txt", "app.py", "main.py", "old.txt"]
        );
        let encoded = serde_json::json!({ "patch": patch }).to_string();
        assert_eq!(tool_paths("apply_patch", &encoded).len(), 4);
    }

    #[test]
    fn restoring_brings_back_edited_and_deleted_files_and_removes_new_ones() {
        let root = scratch("root");
        let session = format!("restore-{}", std::process::id());
        std::fs::write(root.join("edited.txt"), "before").unwrap();
        std::fs::write(root.join("deleted.txt"), "keep me").unwrap();
        begin(&session, 4);
        let touched = |name: &str| format!(r#"{{"path":"{name}"}}"#);
        for name in ["edited.txt", "deleted.txt", "created.txt"] {
            before_tool(&session, Some(&root), "write_file", &touched(name));
        }
        std::fs::write(root.join("edited.txt"), "after").unwrap();
        std::fs::remove_file(root.join("deleted.txt")).unwrap();
        std::fs::write(root.join("created.txt"), "new").unwrap();
        assert_eq!(counts(&session).get(&4), Some(&3));
        assert_eq!(restore(&session, &root, 4), 3);
        assert_eq!(
            std::fs::read_to_string(root.join("edited.txt")).unwrap(),
            "before"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("deleted.txt")).unwrap(),
            "keep me"
        );
        assert!(!root.join("created.txt").exists());
        forget_session(&session);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_first_capture_of_a_file_in_a_turn_wins_and_later_turns_roll_back_in_order() {
        let root = scratch("order");
        let session = format!("order-{}", std::process::id());
        std::fs::write(root.join("a.txt"), "v1").unwrap();
        capture(&session, &root, 2, &["a.txt".to_owned()]);
        std::fs::write(root.join("a.txt"), "v2").unwrap();
        capture(&session, &root, 2, &["a.txt".to_owned()]);
        capture(&session, &root, 6, &["a.txt".to_owned()]);
        std::fs::write(root.join("a.txt"), "v3").unwrap();
        assert_eq!(restore(&session, &root, 6), 1);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "v2");
        assert_eq!(restore(&session, &root, 2), 1);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "v1");
        forget_from(&session, 6);
        assert!(!counts(&session).contains_key(&6));
        assert!(counts(&session).contains_key(&2));
        forget_session(&session);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn paths_outside_the_project_are_never_captured_or_touched() {
        let root = scratch("outside");
        let session = format!("outside-{}", std::process::id());
        let other = scratch("other");
        std::fs::write(other.join("secret.txt"), "x").unwrap();
        capture(
            &session,
            &root,
            1,
            &[
                "../escape.txt".to_owned(),
                other.join("secret.txt").display().to_string(),
            ],
        );
        assert_eq!(counts(&session).len(), 0);
        forget_session(&session);
        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(other).ok();
    }
    #[test]
    fn selective_restore_checks_the_preview_digest() {
        let root = scratch("selective");
        let session = format!("selective-{}", std::process::id());
        let path = root.join("a.txt");
        std::fs::write(&path, "original").unwrap();
        super::begin(&session, 2);
        super::tool(&session, &root, "checkpoint_create", r#"{"path":"a.txt"}"#).unwrap();
        std::fs::write(&path, "changed").unwrap();
        super::begin(&session, 3);
        let preview = super::tool(
            &session,
            &root,
            "checkpoint_diff",
            r#"{"turn":2,"path":"a.txt"}"#,
        )
        .unwrap();
        let hash = preview
            .lines()
            .next()
            .unwrap()
            .strip_prefix("expected_sha256: ")
            .unwrap();
        let args = serde_json::json!({"path":"a.txt","turn":2,"expected_sha256":hash}).to_string();
        std::fs::write(&path, "manual edit").unwrap();
        assert!(super::tool(&session, &root, "checkpoint_restore_file", &args).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "manual edit");
        std::fs::write(&path, "changed").unwrap();
        super::tool(&session, &root, "checkpoint_restore_file", &args).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        super::forget_session(&session);
        std::fs::remove_dir_all(root).unwrap();
    }
}
