use std::{
    fmt::Write as _,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use bh_types::{ProviderSpec, ToolSpec, ipc::ToolPreview};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Agent,
    app_config::{self, Act, Plan, Route, text},
    app_profiles, spec,
};
use crate::app_control::AppControl;

pub(super) const NAMES: [&str; 2] = ["change_history", "change_undo"];
const MAX_CARD_BYTES: usize = 100_000;
const MAX_TEXT_BYTES: usize = 200 * 1024;
const MAX_COPIED_FILES: usize = 500;
const MAX_COPIED_BYTES: u64 = 20 * 1024 * 1024;
const MAX_LISTED: usize = 30;
const KEPT_CHANGES: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileEdit {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Change {
    Files {
        edits: Vec<FileEdit>,
        source: Option<PathBuf>,
        created: Option<PathBuf>,
    },
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    Settings {
        values: Vec<(String, Value, Value)>,
    },
    Routes {
        models: Vec<(String, Route, Route)>,
    },
    Provider {
        id: String,
        before: Option<Box<ProviderSpec>>,
        after: Option<Box<ProviderSpec>>,
    },
}

#[derive(Serialize, Deserialize)]
struct Entry {
    title: String,
    at: u64,
    #[serde(default)]
    undone: bool,
    #[serde(default)]
    undo_of: Option<u64>,
    change: Change,
}

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "change_history",
            "List the changes made to Barry itself through its own tools: settings, agents and their models, skills, instructions, slash commands, profiles and model providers. Give id to see one change in full.",
            r#"{"type":"object","properties":{"id":{"type":"integer","minimum":1}},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "change_undo",
            "Undo one change from change_history, or the latest one when id is left out. It works only while nothing else has changed the same thing since. The user always sees what will be put back first.",
            r#"{"type":"object","properties":{"id":{"type":"integer","minimum":1}},"required":[],"additionalProperties":false}"#,
        ),
    ]
}

pub(super) fn global(agent: &Agent<'_>) -> Result<PathBuf, String> {
    agent
        .extensions
        .map(|extensions| extensions.global().to_path_buf())
        .ok_or_else(|| "Barry's data folder is not available.".to_owned())
}

fn bases(agent: &Agent<'_>) -> Vec<PathBuf> {
    agent
        .project
        .map(Path::to_path_buf)
        .into_iter()
        .chain(global(agent).ok())
        .collect()
}

pub(super) fn holds(base: &Path, path: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(base) else {
        return false;
    };
    if rest.as_os_str().is_empty()
        || !rest
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return false;
    }
    let Ok(root) = base.canonicalize() else {
        return !base.exists();
    };
    path.ancestors()
        .find(|ancestor| ancestor.symlink_metadata().is_ok())
        .and_then(|ancestor| ancestor.canonicalize().ok())
        .is_some_and(|real| real.starts_with(root))
}

fn allowed(agent: &Agent<'_>, path: &Path) -> Result<PathBuf, String> {
    bases(agent)
        .into_iter()
        .find(|base| holds(base, path))
        .ok_or_else(|| {
            format!(
                "{} is outside this project and Barry's own folder.",
                path.display()
            )
        })
}

pub(super) fn current(path: &Path) -> Result<Option<String>, String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_TEXT_BYTES as u64 => {
            Err(format!("{} is too large to change here.", path.display()))
        }
        Ok(_) => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|error| format!("{} cannot be read: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{} cannot be read: {error}", path.display())),
    }
}

fn visible(line: &str) -> String {
    line.chars()
        .map(|symbol| {
            let hidden = matches!(symbol, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
            if hidden || symbol.is_control() && symbol != '\t' {
                symbol.escape_unicode().to_string()
            } else {
                symbol.to_string()
            }
        })
        .collect()
}

fn difference(edits: &[FileEdit]) -> String {
    let mut out = String::new();
    for edit in edits {
        let old: Vec<&str> = edit.before.iter().flat_map(|text| text.lines()).collect();
        let new: Vec<&str> = edit.after.iter().flat_map(|text| text.lines()).collect();
        let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let place = match (&edit.before, &edit.after) {
            (None, _) => "new file".to_owned(),
            (_, None) => "removed".to_owned(),
            _ => format!("from line {}", start + 1),
        };
        let _ = writeln!(out, "{} ({place})", visible(&edit.path.to_string_lossy()));
        for line in &old[start..old.len() - end] {
            let _ = writeln!(out, "- {}", visible(line));
        }
        for line in &new[start..new.len() - end] {
            let _ = writeln!(out, "+ {}", visible(line));
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

pub(super) struct Draft {
    pub title: String,
    pub note: Option<String>,
    pub summary: String,
    pub edits: Vec<FileEdit>,
    pub source: Option<PathBuf>,
    pub created: Option<PathBuf>,
}

pub(super) fn plan_files(agent: &Agent<'_>, draft: Draft) -> Result<Plan, String> {
    let edits: Vec<FileEdit> = draft
        .edits
        .into_iter()
        .filter(|edit| edit.before != edit.after)
        .collect();
    if edits.is_empty() && draft.source.is_none() {
        return Err("This would not change anything.".to_owned());
    }
    for edit in &edits {
        allowed(agent, &edit.path)?;
        if edit
            .after
            .as_ref()
            .is_some_and(|text| text.len() > MAX_TEXT_BYTES)
        {
            return Err(format!(
                "The text for {} is over {MAX_TEXT_BYTES} bytes.",
                edit.path.display()
            ));
        }
    }
    let diff = difference(&edits);
    if diff.len() > MAX_CARD_BYTES {
        return Err(
            "This is too much for the user to check at once. Save fewer or shorter files per call."
                .to_owned(),
        );
    }
    Ok(Plan {
        preview: ToolPreview {
            title: draft.title,
            path: draft
                .created
                .as_ref()
                .or_else(|| edits.first().map(|edit| &edit.path))
                .map(|path| path.display().to_string()),
            diff: Some(diff),
            note: draft.note,
            ..ToolPreview::default()
        },
        act: Act::Change {
            change: Change::Files {
                edits,
                source: draft.source,
                created: draft.created,
            },
            summary: draft.summary,
        },
    })
}

pub(super) fn free_place(path: &Path, folder: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .ok_or("The name is not available.")?
        .to_string_lossy()
        .into_owned();
    let mut target = folder.join(&name);
    let mut copy = 2;
    while target.symlink_metadata().is_ok() {
        target = folder.join(format!("{copy}-{name}"));
        copy += 1;
    }
    Ok(target)
}

pub(super) fn plan_removal(
    agent: &Agent<'_>,
    path: PathBuf,
    folder: &Path,
    what: &str,
) -> Result<Plan, String> {
    allowed(agent, &path)?;
    let to = free_place(&path, folder)?;
    allowed(agent, &to)?;
    Ok(Plan {
        preview: ToolPreview {
            title: format!("Remove the {what}"),
            path: Some(path.display().to_string()),
            note: Some(format!("It is kept as {}.", to.display())),
            ..ToolPreview::default()
        },
        act: Act::Change {
            summary: format!("Removed the {what}. It was kept as {}.", to.display()),
            change: Change::Moved { from: path, to },
        },
    })
}

fn store(path: &Path, text: Option<&str>) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{} cannot be changed: {error}", path.display());
    let Some(text) = text else {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failed(error)),
            _ => Ok(()),
        };
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    std::fs::write(&temporary, text)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(failed)
}

fn copy_folder(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{} cannot be copied: {error}", from.display());
    let mut pending = vec![(from.to_path_buf(), to.to_path_buf())];
    let (mut files, mut bytes) = (0, 0);
    while let Some((from, to)) = pending.pop() {
        std::fs::create_dir_all(&to).map_err(failed)?;
        for entry in std::fs::read_dir(&from).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            let target = to.join(entry.file_name());
            if kind.is_dir() {
                pending.push((entry.path(), target));
            } else if kind.is_file() {
                files += 1;
                bytes += entry.metadata().map_err(failed)?.len();
                if files > MAX_COPIED_FILES || bytes > MAX_COPIED_BYTES {
                    return Err("The skill is too large to copy.".to_owned());
                }
                std::fs::copy(entry.path(), target).map_err(failed)?;
            }
        }
    }
    Ok(())
}

fn write_all(edits: &[FileEdit]) -> Result<(), String> {
    for edit in edits {
        if current(&edit.path)? != edit.before {
            return Err(format!(
                "{} changed in the meantime, so nothing was saved. Read it again and retry.",
                edit.path.display()
            ));
        }
    }
    for (index, edit) in edits.iter().enumerate() {
        if let Err(error) = store(&edit.path, edit.after.as_deref()) {
            for done in edits[..index].iter().rev() {
                if let Err(second) = store(&done.path, done.before.as_deref()) {
                    return Err(format!("{error} {second}"));
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

fn tidy(agent: &Agent<'_>, edits: &[FileEdit]) {
    for edit in edits.iter().filter(|edit| edit.after.is_none()) {
        let Ok(base) = allowed(agent, &edit.path) else {
            continue;
        };
        for folder in edit.path.ancestors().skip(1) {
            if folder == base || std::fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

fn perform(agent: &Agent<'_>, app: &dyn AppControl, change: &Change) -> Result<(), String> {
    match change {
        Change::Files {
            edits,
            source,
            created,
        } => {
            for path in edits.iter().map(|edit| &edit.path).chain(created) {
                allowed(agent, path)?;
            }
            if let Some(folder) = created
                && folder.symlink_metadata().is_ok()
            {
                return Err(format!("{} already exists.", folder.display()));
            }
            let copied = match (source, created) {
                (Some(from), Some(to)) => copy_folder(from, to),
                _ => Ok(()),
            };
            let saved = copied.and_then(|()| write_all(edits));
            if let (Err(error), Some(folder)) = (&saved, created)
                && folder.exists()
                && let Err(second) = std::fs::remove_dir_all(folder)
            {
                return Err(format!(
                    "{error} {} was left behind: {second}",
                    folder.display()
                ));
            }
            saved?;
            tidy(agent, edits);
        }
        Change::Moved { from, to } => {
            allowed(agent, from)?;
            allowed(agent, to)?;
            if to.symlink_metadata().is_ok() {
                return Err(format!("{} already exists.", to.display()));
            }
            if let Some(folder) = to.parent() {
                std::fs::create_dir_all(folder)
                    .map_err(|error| format!("{} cannot be created: {error}", folder.display()))?;
            }
            std::fs::rename(from, to)
                .map_err(|error| format!("{} cannot be moved: {error}", from.display()))?;
        }
        Change::Provider { id, before, after } => {
            app_profiles::store_provider(app, id, before.as_deref(), after.as_deref())?;
        }
        Change::Settings { .. } | Change::Routes { .. } => {
            return Err("Settings are saved separately.".to_owned());
        }
    }
    Ok(())
}

pub(super) fn apply(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    change: &Change,
    title: &str,
    undo_of: Option<u64>,
) -> Result<(), String> {
    let folder = global(agent).ok().map(|folder| folder.join("changes"));
    let recorded = match &folder {
        Some(folder) => Some(record(folder, title, change, undo_of)?),
        None => None,
    };
    let outcome = perform(agent, app, change);
    if outcome.is_err()
        && let Some((folder, id)) = folder.zip(recorded)
    {
        let _ = std::fs::remove_file(entry_path(&folder, id));
    }
    outcome?;
    app.extensions_changed();
    Ok(())
}

pub(super) fn note(agent: &Agent<'_>, title: &str, change: &Change, undo_of: Option<u64>) {
    if let Ok(folder) = global(agent)
        && let Err(error) = record(&folder.join("changes"), title, change, undo_of)
    {
        tracing::warn!(%error, "a change could not be recorded for undo");
    }
}

fn entry_path(folder: &Path, id: u64) -> PathBuf {
    folder.join(format!("{id:06}.json"))
}

fn ids(folder: &Path) -> Vec<u64> {
    let mut ids: Vec<u64> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name();
            name.to_str()?.strip_suffix(".json")?.parse().ok()
        })
        .collect();
    ids.sort_unstable();
    ids
}

fn record(
    folder: &Path,
    title: &str,
    change: &Change,
    undo_of: Option<u64>,
) -> Result<u64, String> {
    std::fs::create_dir_all(folder)
        .map_err(|error| format!("{} cannot be created: {error}", folder.display()))?;
    let entry = Entry {
        title: title.to_owned(),
        at: now(),
        undone: false,
        undo_of,
        change: change.clone(),
    };
    let text = serde_json::to_string_pretty(&entry).map_err(|error| error.to_string())?;
    let known = ids(folder);
    let mut id = known.last().map_or(1, |last| last + 1);
    loop {
        match std::fs::File::create_new(entry_path(folder, id)) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => id += 1,
            Err(error) => return Err(format!("The change cannot be recorded: {error}")),
        }
    }
    store(&entry_path(folder, id), Some(&text))?;
    for old in known.iter().rev().skip(KEPT_CHANGES - 1) {
        store(&entry_path(folder, *old), None)?;
    }
    Ok(id)
}

fn load(folder: &Path, id: u64) -> Result<Entry, String> {
    let text = std::fs::read_to_string(entry_path(folder, id))
        .map_err(|_| format!("There is no change {id}. See change_history."))?;
    serde_json::from_str(&text).map_err(|error| format!("Change {id} cannot be read: {error}"))
}

pub(super) fn mark_undone(agent: &Agent<'_>, id: u64) -> Result<(), String> {
    let folder = global(agent)?.join("changes");
    let mut entry = load(&folder, id)?;
    entry.undone = true;
    let restored = entry.undo_of;
    let save = |id: u64, entry: &Entry| {
        let text = serde_json::to_string_pretty(entry).map_err(|error| error.to_string())?;
        store(&entry_path(&folder, id), Some(&text))
    };
    save(id, &entry)?;
    if let Some(id) = restored
        && let Ok(mut entry) = load(&folder, id)
    {
        entry.undone = false;
        save(id, &entry)?;
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn age(at: u64) -> String {
    let (count, unit) = match now().saturating_sub(at) / 60 {
        0 => return "just now".to_owned(),
        minutes @ 1..60 => (minutes, "min"),
        minutes @ 60..1440 => (minutes / 60, "h"),
        minutes => (minutes / 1440, "d"),
    };
    format!("{count} {unit} ago")
}

fn details(change: &Change) -> String {
    let shown = |value: &Value| super::excerpt(&value.to_string(), 600);
    match change {
        Change::Files {
            edits,
            source,
            created,
        } => {
            let mut out = String::new();
            if let (Some(source), Some(created)) = (source, created) {
                let _ = writeln!(out, "Copied {} to {}.", source.display(), created.display());
            }
            out + &difference(edits)
        }
        Change::Moved { from, to } => format!("Moved {} to {}.", from.display(), to.display()),
        Change::Settings { values } => values
            .iter()
            .map(|(key, before, after)| format!("{key}: {} → {}", shown(before), shown(after)))
            .collect::<Vec<_>>()
            .join("\n"),
        Change::Routes { models } => models
            .iter()
            .map(|(role, before, after)| {
                format!(
                    "{role}: {} → {}",
                    app_config::target_name(before.as_ref()),
                    app_config::target_name(after.as_ref())
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Change::Provider { before, after, .. } => {
            let address = |spec: &Option<Box<ProviderSpec>>| {
                spec.as_ref()
                    .map_or_else(|| "none".to_owned(), |spec| app_profiles::about(spec))
            };
            format!("{} → {}", address(before), address(after))
        }
    }
}

pub(super) fn plan_history(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let folder = global(agent)?.join("changes");
    if let Some(id) = args["id"].as_u64() {
        let entry = load(&folder, id)?;
        return Ok(Plan::report(
            "Read one change",
            format!(
                "{} ({}){}\n{}",
                entry.title,
                age(entry.at),
                if entry.undone { ", undone" } else { "" },
                details(&entry.change)
            ),
        ));
    }
    let rows: Vec<Value> = ids(&folder)
        .into_iter()
        .rev()
        .filter_map(|id| Some((id, load(&folder, id).ok()?)))
        .take(MAX_LISTED)
        .map(|(id, entry)| {
            json!({"id": id, "change": entry.title, "when": age(entry.at), "undone": entry.undone, "undo_of": entry.undo_of})
        })
        .collect();
    Ok(Plan::report(
        "List changes to Barry",
        if rows.is_empty() {
            "No changes are recorded yet.".to_owned()
        } else {
            Value::Array(rows).to_string()
        },
    ))
}

pub(super) fn plan_undo(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    args: &Value,
) -> Result<Plan, String> {
    let folder = global(agent)?.join("changes");
    let id = match args["id"].as_u64() {
        Some(id) => id,
        None => ids(&folder)
            .into_iter()
            .rev()
            .find(|id| {
                load(&folder, *id).is_ok_and(|entry| !entry.undone && entry.undo_of.is_none())
            })
            .ok_or("There is nothing to undo.")?,
    };
    let entry = load(&folder, id)?;
    if entry.undone {
        return Err(format!("Change {id} was already undone."));
    }
    let title = format!("Undo: {}", entry.title);
    let summary = format!("Undone: {}", entry.title);
    let mut plan = match entry.change {
        Change::Settings { values } => app_config::undo_settings(app, values)?,
        Change::Routes { models } => app_config::undo_routes(app, models)?,
        change => invert(agent, app, change, summary)?,
    };
    plan.preview.title.clone_from(&title);
    plan.act = Act::Undo {
        id,
        title,
        act: Box::new(plan.act),
    };
    Ok(plan)
}

fn invert(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    change: Change,
    summary: String,
) -> Result<Plan, String> {
    let moved = "This changed since, so it cannot be undone automatically.";
    let change = match change {
        Change::Files {
            created: Some(folder),
            ..
        } => {
            let base = allowed(agent, &folder)?;
            let shelf = if agent.project == Some(base.as_path()) {
                base.join(".barry").join("removed")
            } else {
                base.join("removed")
            };
            Change::Moved {
                to: free_place(&folder, &shelf)?,
                from: folder,
            }
        }
        Change::Files { edits, .. } => {
            let mut back = Vec::new();
            for edit in edits.into_iter().rev() {
                allowed(agent, &edit.path)?;
                if current(&edit.path)? != edit.after {
                    return Err(format!("{moved} See {}.", edit.path.display()));
                }
                back.push(FileEdit {
                    path: edit.path,
                    before: edit.after,
                    after: edit.before,
                });
            }
            Change::Files {
                edits: back,
                source: None,
                created: None,
            }
        }
        Change::Moved { from, to } => Change::Moved { from: to, to: from },
        Change::Provider { id, before, after } => {
            if app_profiles::provider(&app.settings()?, &id).as_ref() != after.as_deref() {
                return Err(moved.to_owned());
            }
            Change::Provider {
                id,
                before: after,
                after: before,
            }
        }
        other => other,
    };
    if let Change::Moved { from, to } = &change {
        allowed(agent, from)?;
        allowed(agent, to)?;
        if from.symlink_metadata().is_err() || to.symlink_metadata().is_ok() {
            return Err(moved.to_owned());
        }
    }
    Ok(Plan {
        preview: ToolPreview {
            diff: Some(details(&change)),
            ..ToolPreview::default()
        },
        act: Act::Change { change, summary },
    })
}

pub(super) fn relative(raw: &str) -> Result<PathBuf, String> {
    const RESERVED: [&str; 6] = ["con", "prn", "aux", "nul", "com", "lpt"];
    let raw = raw.trim().replace('\\', "/");
    let bad = |part: &str| {
        let stem = part.split('.').next().unwrap_or_default().to_lowercase();
        let device = RESERVED.iter().any(|name| {
            stem.strip_prefix(name).is_some_and(|rest| {
                if name.starts_with("com") || name.starts_with("lpt") {
                    rest.chars().count() == 1 && rest.chars().all(char::is_numeric)
                } else {
                    rest.is_empty()
                }
            })
        });
        device
            || part.is_empty()
            || part.starts_with('.')
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|symbol| symbol.is_control() || "<>:\"|?*".contains(symbol))
    };
    if raw.len() > 200 || raw.split('/').any(bad) {
        return Err(format!(
            "{raw} is not a usable file name inside the folder."
        ));
    }
    Ok(raw.split('/').collect())
}

pub(super) fn wanted_file(
    args: &Value,
    key: &str,
) -> Result<Vec<(String, Option<String>)>, String> {
    match &args[key] {
        Value::Null => Ok(Vec::new()),
        Value::Object(entries) => entries
            .iter()
            .map(|(name, value)| {
                let body = value
                    .as_str()
                    .ok_or_else(|| format!("Give the text of {name} in {key}."))?;
                Ok((
                    name.clone(),
                    (!body.trim().is_empty()).then(|| body.to_owned()),
                ))
            })
            .collect(),
        _ => Err(format!("Give {key} as an object of names and texts.")),
    }
}

pub(super) fn scope_base(agent: &Agent<'_>, args: &Value) -> Result<(PathBuf, bool), String> {
    if text(args, "scope").as_deref() == Some("project") {
        Ok((
            agent.project.ok_or("Open a project first.")?.to_path_buf(),
            true,
        ))
    } else {
        Ok((global(agent)?, false))
    }
}
