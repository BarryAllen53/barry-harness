use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

mod archive;
pub mod seed;

const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
const TOOL_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUTPUT: usize = 4_096;
const MANIFEST_DIR: &str = ".bh-catalog";
const STAGING_PREFIX: &str = ".staging-";

static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("Could not download {name}. Check your internet connection.")]
    Offline { name: &'static str },
    #[error("Could not install {name}: {detail}")]
    Failed { name: &'static str, detail: String },
    #[error("Could not install {name}: {detail}")]
    TooLarge { name: &'static str, detail: String },
}

#[derive(Clone, Copy)]
enum ToolStep {
    Run,
    Leave,
}

impl InstallError {
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline { .. })
    }

    pub fn is_too_large(&self) -> bool {
        matches!(self, Self::TooLarge { .. })
    }
}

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
    pub archive: &'static str,
    pub repo_path: &'static str,
    pub recommended: bool,
    pub tool: Option<ToolInstall>,
}

const ENTRIES: [CatalogEntry; 4] = [
    CatalogEntry {
        id: "superpowers",
        kind: CatalogKind::Skill,
        name: "Superpowers",
        description: "A software development method built from composable skills: brainstorming, plans, TDD, review, debugging.",
        source: "https://github.com/obra/superpowers",
        archive: "https://codeload.github.com/obra/superpowers/zip/22f0b463e7a5e579904dd6211a520321035526f7",
        repo_path: "skills",
        recommended: true,
        tool: None,
    },
    CatalogEntry {
        id: "ponytail",
        kind: CatalogKind::Skill,
        name: "Ponytail",
        description: "A lazy senior developer mode: the smallest change that fully solves the task, plus review and audit helpers.",
        source: "https://github.com/DietrichGebert/ponytail",
        archive: "https://codeload.github.com/DietrichGebert/ponytail/zip/ebd8654c2c627f721eb8f9c0d1bd4090a29f9e10",
        repo_path: "skills",
        recommended: true,
        tool: None,
    },
    CatalogEntry {
        id: "gsd",
        kind: CatalogKind::Skill,
        name: "GSD (Get Shit Done)",
        description: "Project management for solo work: milestones, phases, checkpoints and a workflow per step.",
        source: "https://github.com/ctsstc/get-shit-done-skills",
        archive: "https://codeload.github.com/ctsstc/get-shit-done-skills/zip/39c8e2d117c94cb7e86a4199666c0cb5ed88f32e",
        repo_path: ".kilocode/skills",
        recommended: true,
        tool: None,
    },
    CatalogEntry {
        id: "graphify",
        kind: CatalogKind::Skill,
        name: "Graphify",
        description: "Turns a folder of code and docs into a queryable knowledge graph, with the CLI installed from PyPI.",
        source: "https://github.com/safishamsi/graphify",
        archive: "https://codeload.github.com/safishamsi/graphify/zip/9d5aaf128f36a4b58fdff617434b3fb114dbbd19",
        repo_path: "skills",
        recommended: true,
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

pub async fn install(entry: &CatalogEntry, global: &Path) -> Result<String, InstallError> {
    install_with(entry, global, ToolStep::Run).await
}

pub async fn install_skills(entry: &CatalogEntry, global: &Path) -> Result<String, InstallError> {
    install_with(entry, global, ToolStep::Leave).await
}

async fn install_with(
    entry: &CatalogEntry,
    global: &Path,
    tool_step: ToolStep,
) -> Result<String, InstallError> {
    let _guard = INSTALL_LOCK.lock().await;
    let outcome = install_locked(entry, global, tool_step).await;
    match &outcome {
        Ok(notes) => tracing::info!(id = entry.id, %notes, "catalog entry installed"),
        Err(error) => tracing::warn!(id = entry.id, %error, "catalog entry was not installed"),
    }
    outcome
}

async fn install_locked(
    entry: &CatalogEntry,
    global: &Path,
    tool_step: ToolStep,
) -> Result<String, InstallError> {
    let failed = |detail: String| InstallError::Failed {
        name: entry.name,
        detail,
    };
    let bytes = archive::download(entry.archive)
        .await
        .map_err(|error| archive_failure(entry, error))?;
    let target = global.to_path_buf();
    let copied = tokio::task::spawn_blocking({
        let entry = *entry;
        move || place_skills(&entry, &bytes, &target)
    })
    .await
    .map_err(|error| failed(format!("the unpacking task stopped: {error}")))??;
    let mut notes = vec![format!("{} skills installed", copied.len())];
    let mut tool_error = None;
    if let Some(tool) = entry.tool {
        if matches!(tool_step, ToolStep::Leave) {
            notes.push(format!(
                "the command line tool ({}) is left to the Install button",
                tool.program
            ));
        } else if tool_available(tool.program).await {
            match run(tool.program, tool.args, INSTALL_TIMEOUT).await {
                Ok(_) => notes.push(format!("{} installed", tool.program)),
                Err(error) => tool_error = Some(error),
            }
        } else {
            notes.push(format!(
                "the command line tool was skipped because {} is not installed",
                tool.program
            ));
        }
    }
    let notes = notes.join(", ");
    write_manifest(global, entry.id, &copied).map_err(failed)?;
    match tool_error {
        Some(error) => Err(failed(format!(
            "{notes}, but the command line tool failed: {error}"
        ))),
        None => Ok(notes),
    }
}

fn archive_failure(entry: &CatalogEntry, error: archive::ArchiveError) -> InstallError {
    match error {
        archive::ArchiveError::Unreachable(detail) => {
            tracing::warn!(id = entry.id, %detail, "the archive download failed");
            InstallError::Offline { name: entry.name }
        }
        archive::ArchiveError::TooLarge(detail) => InstallError::TooLarge {
            name: entry.name,
            detail,
        },
        other => InstallError::Failed {
            name: entry.name,
            detail: other.to_string(),
        },
    }
}

async fn tool_available(program: &str) -> bool {
    run(program, &["--version"], TOOL_PROBE_TIMEOUT)
        .await
        .is_ok()
}

fn place_skills(
    entry: &CatalogEntry,
    bytes: &[u8],
    global: &Path,
) -> Result<Vec<String>, InstallError> {
    let failed = |detail: String| InstallError::Failed {
        name: entry.name,
        detail,
    };
    let skills = global.join("skills");
    fs::create_dir_all(&skills)
        .map_err(|error| failed(format!("{} cannot be created: {error}", skills.display())))?;
    let manifests = manifest_dir(global);
    fs::create_dir_all(&manifests).map_err(|error| {
        failed(format!(
            "{} cannot be created: {error}",
            manifests.display()
        ))
    })?;
    recover_leftovers(&manifests, &skills);
    let staging = manifests.join(format!("{STAGING_PREFIX}{}", entry.id));
    let claimed = manifest_paths(global, entry.id);
    let outcome = unpack_and_swap(entry, bytes, &skills, &staging, &claimed);
    if let Err(error) = fs::remove_dir_all(&staging) {
        tracing::warn!(%error, path = %staging.display(), "the staging folder could not be removed");
    }
    outcome
}

fn recover_leftovers(manifests: &Path, skills: &Path) {
    let Ok(listing) = fs::read_dir(manifests) else {
        return;
    };
    for item in listing.filter_map(Result::ok) {
        let leftover = item.path();
        let is_staging = item
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(STAGING_PREFIX));
        if !is_staging || !leftover.is_dir() {
            continue;
        }
        let backups = fs::read_dir(leftover.join("old"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok);
        for backup in backups {
            let target = skills.join(backup.file_name());
            if !target.exists() {
                log_failure(
                    fs::rename(backup.path(), &target),
                    "an interrupted install could not be undone",
                    &target,
                );
            }
        }
        log_failure(
            fs::remove_dir_all(&leftover),
            "a leftover staging folder could not be removed",
            &leftover,
        );
    }
}

fn log_failure(outcome: std::io::Result<()>, message: &str, path: &Path) {
    if let Err(error) = outcome {
        tracing::warn!(%error, path = %path.display(), "{message}");
    }
}

fn unpack_and_swap(
    entry: &CatalogEntry,
    bytes: &[u8],
    skills: &Path,
    staging: &Path,
    claimed: &[String],
) -> Result<Vec<String>, InstallError> {
    let failed = |detail: String| InstallError::Failed {
        name: entry.name,
        detail,
    };
    let fresh = staging.join("new");
    let backups = staging.join("old");
    for folder in [&fresh, &backups] {
        fs::create_dir_all(folder)
            .map_err(|error| failed(format!("{} cannot be created: {error}", folder.display())))?;
    }
    archive::extract_folder(bytes, entry.repo_path, &fresh)
        .map_err(|error| archive_failure(entry, error))?;
    let mut names: Vec<String> = fs::read_dir(&fresh)
        .map_err(|error| failed(format!("{} cannot be read: {error}", fresh.display())))?
        .filter_map(Result::ok)
        .filter(|item| item.path().join("SKILL.md").is_file())
        .filter_map(|item| item.file_name().into_string().ok())
        .filter(|name| is_folder_name(name))
        .collect();
    names.sort();
    if names.is_empty() {
        return Err(failed(format!(
            "the download held no skill folders in {}",
            entry.repo_path
        )));
    }
    if let Some(foreign) = names
        .iter()
        .find(|name| skills.join(name).exists() && !claimed.contains(name))
    {
        return Err(failed(format!(
            "the skills folder already has a {foreign} folder that was not installed from the catalog, so it was left alone"
        )));
    }
    let mut swapped: Vec<(&str, bool)> = Vec::new();
    for name in &names {
        let target = skills.join(name);
        let backup = backups.join(name);
        let had_old = target.exists();
        if had_old && let Err(error) = fs::rename(&target, &backup) {
            roll_back(skills, &backups, &swapped);
            return Err(failed(format!(
                "{} cannot be replaced: {error}",
                target.display()
            )));
        }
        if let Err(error) = fs::rename(fresh.join(name), &target) {
            if had_old {
                log_failure(
                    fs::rename(&backup, &target),
                    "the previous folder could not be restored",
                    &target,
                );
            }
            roll_back(skills, &backups, &swapped);
            return Err(failed(format!(
                "{} cannot be installed: {error}",
                target.display()
            )));
        }
        swapped.push((name, had_old));
    }
    Ok(names)
}

fn roll_back(skills: &Path, backups: &Path, swapped: &[(&str, bool)]) {
    for (name, had_old) in swapped.iter().rev() {
        let target = skills.join(name);
        log_failure(
            fs::remove_dir_all(&target),
            "an installed folder could not be rolled back",
            &target,
        );
        if *had_old {
            log_failure(
                fs::rename(backups.join(name), &target),
                "the previous folder could not be restored",
                &target,
            );
        }
    }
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
    let mut command = tokio::process::Command::new(bh_process::resolve_program(program));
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
    let cut = text.len() > MAX_OUTPUT;
    cap_utf8(&mut text, MAX_OUTPUT);
    if cut {
        text.push_str("\n[the rest of the output was cut]");
    }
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

    use std::io::{Cursor, Write};

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::{CatalogKind, entries_of, find};

    fn archive(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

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

    #[test]
    fn skill_folders_are_placed_and_the_staging_folder_is_removed() {
        let global = scratch("place");
        let bytes = archive(&[
            ("pony-HEAD/skills/ponytail/SKILL.md", "main"),
            ("pony-HEAD/skills/ponytail/extra/a.md", "a"),
            ("pony-HEAD/skills/ponytail-review/SKILL.md", "review"),
            ("pony-HEAD/skills/not-a-skill/readme.md", "none"),
            ("pony-HEAD/other/SKILL.md", "outside"),
        ]);
        let entry = find("ponytail").unwrap();
        let names = super::place_skills(entry, &bytes, &global).unwrap();
        assert_eq!(
            names,
            vec!["ponytail".to_owned(), "ponytail-review".to_owned()]
        );
        super::write_manifest(&global, entry.id, &names).unwrap();
        assert!(global.join("skills/ponytail/extra/a.md").is_file());
        assert!(!global.join("skills/not-a-skill").exists());
        assert!(!global.join(".bh-catalog/.staging-ponytail").exists());
        assert!(super::status(entry, &global).installed);
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn a_reinstall_replaces_the_old_folder_contents() {
        let global = scratch("replace");
        let entry = find("ponytail").unwrap();
        std::fs::create_dir_all(global.join("skills/ponytail")).unwrap();
        std::fs::write(global.join("skills/ponytail/stale.md"), "old").unwrap();
        super::write_manifest(&global, entry.id, &["ponytail".to_owned()]).unwrap();
        let bytes = archive(&[("pony-HEAD/skills/ponytail/SKILL.md", "new")]);
        super::place_skills(entry, &bytes, &global).unwrap();
        assert!(!global.join("skills/ponytail/stale.md").exists());
        assert!(global.join("skills/ponytail/SKILL.md").is_file());
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn a_folder_the_catalog_did_not_install_is_never_replaced() {
        let global = scratch("foreign");
        let entry = find("ponytail").unwrap();
        std::fs::create_dir_all(global.join("skills/ponytail")).unwrap();
        std::fs::write(global.join("skills/ponytail/mine.md"), "mine").unwrap();
        let bytes = archive(&[
            ("pony-HEAD/skills/ponytail/SKILL.md", "new"),
            ("pony-HEAD/skills/ponytail-help/SKILL.md", "help"),
        ]);
        let error = super::place_skills(entry, &bytes, &global).unwrap_err();
        assert!(error.to_string().contains("left alone"));
        assert!(global.join("skills/ponytail/mine.md").is_file());
        assert!(!global.join("skills/ponytail-help").exists());
        assert!(!global.join(".bh-catalog/.staging-ponytail").exists());
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn a_folder_set_aside_by_an_interrupted_install_is_restored() {
        let global = scratch("recover");
        let entry = find("ponytail").unwrap();
        let leftover = global.join(".bh-catalog/.staging-ponytail/old/ponytail");
        std::fs::create_dir_all(&leftover).unwrap();
        std::fs::write(leftover.join("SKILL.md"), "kept").unwrap();
        let bytes = archive(&[("pony-HEAD/skills/ponytail-help/SKILL.md", "help")]);
        super::place_skills(entry, &bytes, &global).unwrap();
        assert_eq!(
            std::fs::read_to_string(global.join("skills/ponytail/SKILL.md")).unwrap(),
            "kept"
        );
        assert!(!global.join(".bh-catalog/.staging-ponytail").exists());
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn a_bad_archive_leaves_nothing_behind() {
        let global = scratch("partial");
        let entry = find("ponytail").unwrap();
        assert!(super::place_skills(entry, b"not a zip", &global).is_err());
        let empty = archive(&[("pony-HEAD/skills/readme.md", "none")]);
        assert!(super::place_skills(entry, &empty, &global).is_err());
        let leftovers: Vec<_> = std::fs::read_dir(global.join("skills")).unwrap().collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(global).ok();
    }

    #[test]
    fn the_catalog_archives_point_at_the_github_download_host() {
        for entry in super::entries() {
            assert!(entry.archive.starts_with("https://codeload.github.com/"));
            let revision = entry.archive.rsplit('/').next().unwrap();
            assert_eq!(revision.len(), 40);
            assert!(revision.chars().all(|digit| digit.is_ascii_hexdigit()));
            assert!(entry.recommended);
        }
    }
}
