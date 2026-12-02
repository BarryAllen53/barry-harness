use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use serde::{Deserialize, Serialize};

pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
const CLONE_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_OUTPUT: usize = 4_096;
const MANIFEST_DIR: &str = ".bh-catalog";

static INSTALL_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogKind {
    Skill,
    Plugin,
}

#[derive(Clone, Copy, Debug)]
pub struct ToolInstall {
    pub program: &'static str,
    pub args: &'static [&'static str],
}

#[derive(Clone, Copy, Debug)]
pub struct CatalogEntry {
    pub id: &'static str,
    pub kind: CatalogKind,
    pub name: &'static str,
    pub description: &'static str,
    pub source: &'static str,
    pub repo: &'static str,
    pub repo_path: &'static str,
    pub tool: Option<ToolInstall>,
}

const ENTRIES: [CatalogEntry; 4] = [
    CatalogEntry {
        id: "superpowers",
        kind: CatalogKind::Skill,
        name: "Superpowers",
        description: "A software development method built from composable skills: brainstorming, plans, TDD, review, debugging.",
        source: "https://github.com/obra/superpowers",
        repo: "https://github.com/obra/superpowers",
        repo_path: "skills",
        tool: None,
    },
    CatalogEntry {
        id: "ponytail",
        kind: CatalogKind::Skill,
        name: "Ponytail",
        description: "A lazy senior developer mode: the smallest change that fully solves the task, plus review and audit helpers.",
        source: "https://github.com/DietrichGebert/ponytail",
        repo: "https://github.com/DietrichGebert/ponytail",
        repo_path: "skills",
        tool: None,
    },
    CatalogEntry {
        id: "gsd",
        kind: CatalogKind::Skill,
        name: "GSD (Get Shit Done)",
        description: "Project management for solo work: milestones, phases, checkpoints and a workflow per step.",
        source: "https://github.com/ctsstc/get-shit-done-skills",
        repo: "https://github.com/ctsstc/get-shit-done-skills",
        repo_path: ".kilocode/skills",
        tool: None,
    },
    CatalogEntry {
        id: "graphify",
        kind: CatalogKind::Skill,
        name: "Graphify",
        description: "Turns a folder of code and docs into a queryable knowledge graph, with the CLI installed from PyPI.",
        source: "https://github.com/safishamsi/graphify",
        repo: "https://github.com/safishamsi/graphify",
        repo_path: "skills",
        tool: Some(ToolInstall {
            program: "uv",
            args: &["tool", "install", "graphifyy"],
        }),
    },
];

pub fn entries() -> &'static [CatalogEntry] {
    &ENTRIES
}

pub fn entries_of(kind: CatalogKind) -> Vec<&'static CatalogEntry> {
    ENTRIES.iter().filter(|entry| entry.kind == kind).collect()
}

pub fn find(id: &str) -> Option<&'static CatalogEntry> {
    ENTRIES.iter().find(|entry| entry.id == id)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryStatus {
    pub id: String,
    pub kind: CatalogKind,
    pub name: String,
    pub description: String,
    pub source: String,
    pub installed: bool,
    pub installed_skills: Vec<String>,
}

pub fn status(entry: &CatalogEntry, global: &Path) -> EntryStatus {
    let paths = manifest_paths(global, entry.id);
    let skills: Vec<String> = paths
        .iter()
        .filter(|path| global.join("skills").join(path).join("SKILL.md").is_file())
        .map(ToString::to_string)
        .collect();
    let installed = !paths.is_empty()
        && paths.iter().all(|path| {
            let directory = global.join("skills").join(path);
            directory.is_dir()
        })
        && !skills.is_empty();
    EntryStatus {
        id: entry.id.to_owned(),
        kind: entry.kind,
        name: entry.name.to_owned(),
        description: entry.description.to_owned(),
        source: entry.source.to_owned(),
        installed,
        installed_skills: skills,
    }
}

pub async fn install(entry: &CatalogEntry, global: &Path) -> Result<String, String> {
    let parent = global.join("skills");
    fs::create_dir_all(&parent).map_err(|error| {
        format!(
            "the skills folder {} cannot be created: {error}",
            parent.display()
        )
    })?;
    let temporary = std::env::temp_dir().join(format!(
        "bh-catalog-{}-{}-{}",
        entry.id,
        std::process::id(),
        INSTALL_COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::remove_dir_all(&temporary).ok();
    fs::create_dir_all(&temporary)
        .map_err(|error| format!("a temporary folder cannot be made: {error}"))?;
    let outcome = install_into(entry, global, &temporary).await;
    fs::remove_dir_all(&temporary).ok();
    outcome
}

async fn install_into(
    entry: &CatalogEntry,
    global: &Path,
    temporary: &Path,
) -> Result<String, String> {
    let repository = temporary.join("repo");
    let output = run(
        "git",
        &[
            "-c",
            "credential.helper=",
            "clone",
            "--depth",
            "1",
            "--single-branch",
            entry.repo,
            &repository.display().to_string(),
        ],
        CLONE_TIMEOUT,
    )
    .await?;
    if !repository.is_dir() {
        return Err(format!("git did not create the repository: {output}"));
    }
    let source = repository.join(entry.repo_path);
    if !source.is_dir() {
        return Err(format!("the repository has no {} folder", entry.repo_path));
    }
    let mut copied: Vec<String> = Vec::new();
    let mut read_dir = fs::read_dir(&source)
        .map_err(|error| format!("{} cannot be read: {error}", source.display()))?;
    let mut folders: Vec<PathBuf> = read_dir
        .by_ref()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("SKILL.md").is_file())
        .collect();
    folders.sort();
    for folder in &folders {
        let Some(name) = folder.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let target = global.join("skills").join(name);
        fs::remove_dir_all(&target).ok();
        if let Err(error) = copy_dir(folder, &target) {
            fs::remove_dir_all(&target).ok();
            for copied_name in &copied {
                fs::remove_dir_all(global.join("skills").join(copied_name)).ok();
            }
            return Err(error);
        }
        copied.push(name.to_owned());
    }
    if copied.is_empty() {
        return Err("the repository held no skill folders".to_owned());
    }
    let mut notes = format!("{} skills installed", copied.len());
    let mut tool_error = None;
    if let Some(tool) = entry.tool {
        let arguments: Vec<&str> = tool.args.to_vec();
        match run(tool.program, &arguments, INSTALL_TIMEOUT).await {
            Ok(_) => {
                let suffix = format!(", {} installed", tool.program);
                notes.push_str(&suffix);
            }
            Err(error) => tool_error = Some(error),
        }
    }
    write_manifest(global, entry.id, &copied)?;
    if let Some(error) = tool_error {
        return Err(format!(
            "{notes}, but the command line tool failed: {error}"
        ));
    }
    Ok(notes)
}

pub fn remove(entry: &CatalogEntry, global: &Path) -> Result<(), String> {
    let paths = manifest_paths(global, entry.id);
    let mut removed = Vec::new();
    for path in &paths {
        let directory = global.join("skills").join(path);
        if directory.is_dir() {
            fs::remove_dir_all(&directory)
                .map_err(|error| format!("{} cannot be removed: {error}", directory.display()))?;
            removed.push(path.clone());
        }
    }
    let manifest = manifest_file(global, entry.id);
    fs::remove_file(&manifest).ok();
    if removed.is_empty() {
        return Err("nothing was installed for this entry".to_owned());
    }
    Ok(())
}

fn manifest_dir(global: &Path) -> PathBuf {
    global.join(MANIFEST_DIR)
}

fn manifest_file(global: &Path, id: &str) -> PathBuf {
    manifest_dir(global).join(format!("{id}.json"))
}

fn is_folder_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn manifest_paths(global: &Path, id: &str) -> Vec<String> {
    let Ok(text) = fs::read_to_string(manifest_file(global, id)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(items) = value.get("skills").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter(|name| is_folder_name(name))
        .map(str::to_owned)
        .collect()
}

fn write_manifest(global: &Path, id: &str, skills: &[String]) -> Result<(), String> {
    let directory = manifest_dir(global);
    fs::create_dir_all(&directory)
        .map_err(|error| format!("{} cannot be created: {error}", directory.display()))?;
    let text = serde_json::json!({ "id": id, "skills": skills });
    fs::write(
        manifest_file(global, id),
        serde_json::to_string_pretty(&text).map_err(|error| error.to_string())?,
    )
    .map_err(|error| {
        format!(
            "{} cannot be written: {error}",
            manifest_dir(global).display()
        )
    })
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to)
        .map_err(|error| format!("{} cannot be created: {error}", to.display()))?;
    for entry in
        fs::read_dir(from).map_err(|error| format!("{} cannot be read: {error}", from.display()))?
    {
        let entry = entry.map_err(|error| error.to_string())?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)
                .map_err(|error| format!("{} cannot be copied: {error}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn cap_utf8(text: &mut String, max: usize) {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}

async fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut command = tokio::process::Command::new(program);
    bh_process::quiet(&mut command)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = command
        .spawn()
        .map_err(|error| format!("{program} could not start: {error}"))?;
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "{program} did not finish within {} seconds",
                timeout.as_secs()
            )
        })?
        .map_err(|error| format!("{program} failed: {error}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let errors = String::from_utf8_lossy(&output.stderr);
    cap_utf8(&mut text, MAX_OUTPUT);
    if !output.status.success() {
        let tail: String = errors.chars().take(MAX_OUTPUT).collect();
        return Err(if tail.trim().is_empty() {
            format!("{program} exited with {}", output.status)
        } else {
            format!("{program} exited with {}: {}", output.status, tail.trim())
        });
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{CatalogKind, entries_of, find};

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("bh-ext-catalog-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn the_catalog_holds_the_github_sources() {
        let all: Vec<&str> = super::entries().iter().map(|entry| entry.id).collect();
        for expected in ["superpowers", "ponytail", "gsd", "graphify"] {
            assert!(all.contains(&expected), "{expected} is missing");
        }
        assert!(entries_of(CatalogKind::Skill).len() >= 4);
        assert!(entries_of(CatalogKind::Plugin).is_empty());
    }

    #[test]
    fn an_entry_that_was_never_installed_is_not_ready() {
        let global = scratch("status");
        std::fs::create_dir_all(global.join("skills")).unwrap();
        let entry = find("ponytail").unwrap();
        let status = super::status(entry, &global);
        assert!(!status.installed);
        assert_eq!(status.installed_skills.len(), 0);
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn a_manifest_and_its_folders_make_an_entry_ready() {
        let global = scratch("ready");
        std::fs::create_dir_all(global.join("skills/ponytail")).unwrap();
        std::fs::write(global.join("skills/ponytail/SKILL.md"), "body").unwrap();
        super::write_manifest(&global, "ponytail", &["ponytail".to_owned()]).unwrap();
        let status = super::status(find("ponytail").unwrap(), &global);
        assert!(status.installed);
        assert_eq!(status.installed_skills, vec!["ponytail".to_owned()]);
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn a_manifest_that_names_paths_outside_skills_is_ignored() {
        let global = scratch("escape");
        std::fs::create_dir_all(global.join("skills/ponytail")).unwrap();
        std::fs::write(global.join("skills/ponytail/SKILL.md"), "body").unwrap();
        std::fs::create_dir_all(global.join("kept")).unwrap();
        std::fs::create_dir_all(global.join(".bh-catalog")).unwrap();
        std::fs::write(
            global.join(".bh-catalog/ponytail.json"),
            r#"{"id":"ponytail","skills":["ponytail","..\\kept","C:\\Windows",".."]}"#,
        )
        .unwrap();
        super::remove(find("ponytail").unwrap(), &global).unwrap();
        assert!(global.join("kept").is_dir());
        assert!(!global.join("skills/ponytail").exists());
        assert!(!global.join(".bh-catalog/ponytail.json").exists());
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn capping_output_never_splits_a_character() {
        let mut text = "世".repeat(2_000);
        super::cap_utf8(&mut text, super::MAX_OUTPUT);
        assert!(text.len() <= super::MAX_OUTPUT);
        assert_eq!(text.chars().count(), 1_365);
    }
}
