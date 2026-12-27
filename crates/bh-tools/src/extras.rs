use std::{
    fmt::Write as _,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    number_arg, relative, string_arg,
};

const MAX_READ_FILES: usize = 20;
const MAX_TREE_ENTRIES: usize = 500;
const MAX_TREE_DEPTH: usize = 6;
const MAX_MEMORY_BYTES: usize = 32 * 1024;
const MAX_SEARCH_FILES: usize = 4_000;
pub(crate) const SKIPPED: [&str; 16] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    ".next",
    ".nuxt",
    "__pycache__",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    "coverage",
    ".idea",
    ".vs",
];

pub fn current_time() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format!("{} (Unix {seconds})", rfc3339(seconds))
}

pub async fn sleep(args: &Value) -> Result<String, ToolError> {
    let seconds = number_arg(args, "seconds")?.unwrap_or(1).clamp(0, 60);
    if seconds > 0 {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
    }
    Ok(format!("waited {seconds} second(s)"))
}

pub fn read_document(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let raw = string_arg(args, "path")?;
    let path = resolve(context.root, &raw)?;
    let name = relative(context.root, &path);
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase());
    if extension.as_deref() == Some("pdf") {
        let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pdf_extract::extract_text(&path)
        }))
        .map_err(|_| invalid(format!("{name} made the PDF reader panic")))?;
        let text =
            extracted.map_err(|error| invalid(format!("{name} is not a readable PDF: {error}")))?;
        let text = text
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let kept: String = text.chars().take(60_000).collect();
        return Ok(if kept.is_empty() {
            format!(
                "{name} contains no extractable text; it may be a scanned PDF. Use view_media or OCR."
            )
        } else if kept.len() < text.len() {
            format!("{kept}\n\n[the rest of the extracted text was cut]")
        } else {
            kept
        });
    }
    crate::read::read(context, &serde_json::json!({ "path": raw }), true)
}

pub fn read_many(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let paths = args
        .get("paths")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("paths must be an array of file paths"))?;
    if paths.is_empty() || paths.len() > MAX_READ_FILES {
        return Err(invalid(format!(
            "paths must hold between 1 and {MAX_READ_FILES} files"
        )));
    }
    let limit = number_arg(args, "limit")?.unwrap_or(400).clamp(1, 2_000);
    let mut out = String::new();
    let mut any_read = false;
    for path in paths {
        let Some(path) = path.as_str() else {
            return Err(invalid("each path must be a string"));
        };
        let _ = writeln!(out, "===== {path} =====");
        match crate::read::read(
            context,
            &serde_json::json!({ "path": path, "limit": limit }),
            false,
        ) {
            Ok(read) => {
                any_read = true;
                out.push_str(&read);
            }
            Err(error) => {
                let _ = write!(out, "[not read: {}]", error.message);
            }
        }
        out.push_str("\n\n");
    }
    if !any_read {
        return Err(ToolError::new(bh_types::ErrorCode::ToolFailed, out));
    }
    Ok(out)
}

pub fn tree(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let raw = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let root = resolve(context.root, raw)?;
    if !root.is_dir() {
        return Err(invalid("path is not a directory"));
    }
    let depth = number_arg(args, "depth")?
        .unwrap_or(2)
        .clamp(1, u64::try_from(MAX_TREE_DEPTH).unwrap_or(6));
    let mut out = String::new();
    let ignore = crate::ignore_file::Ignore::load(context.root);
    for (shown, entry) in walkdir::WalkDir::new(&root)
        .max_depth(usize::try_from(depth).unwrap_or(2))
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0
                || (!ignore.is_ignored(entry.path(), entry.file_type().is_dir())
                    && (!entry.file_type().is_dir()
                        || !SKIPPED.contains(&entry.file_name().to_string_lossy().as_ref())))
        })
        .filter_map(Result::ok)
        .enumerate()
    {
        if shown >= MAX_TREE_ENTRIES {
            out.push_str("[more entries were not shown]\n");
            break;
        }
        let indent = "  ".repeat(entry.depth());
        let name = entry.file_name().to_string_lossy();
        let suffix = if entry.file_type().is_dir() { "/" } else { "" };
        let _ = writeln!(out, "{indent}{name}{suffix}");
    }
    if out.is_empty() {
        Ok("the folder is empty".to_owned())
    } else {
        Ok(out)
    }
}

pub fn memory_read(context: &ToolContext<'_>) -> Result<String, ToolError> {
    let path = memory_file(context.root)?;
    let project = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(invalid(format!("project memory cannot be read: {error}"))),
    };
    let user = std::fs::read_to_string(user_memory_file()).unwrap_or_default();
    let mut out = String::new();
    if !project.trim().is_empty() {
        out.push_str(project.trim());
    }
    if !user.trim().is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str("Notes about the user that apply to every project:\n\n");
        out.push_str(user.trim());
    }
    if out.is_empty() {
        return Ok(format!(
            "no notes are saved in {} yet. Project instructions such as AGENTS.md are loaded into the system context separately and are not part of this memory.",
            relative(context.root, &path)
        ));
    }
    Ok(out)
}

pub fn memory_write(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let text = string_arg(args, "text")?;
    if text.chars().count() > MAX_MEMORY_BYTES {
        return Err(invalid("project memory is limited to 32000 characters"));
    }
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("append");
    if !matches!(mode, "append" | "replace" | "update" | "delete") {
        return Err(invalid("mode must be append or replace, update or delete"));
    }
    let scope = args
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("project");
    let (path, shown) = match scope {
        "project" => {
            let path = memory_file(context.root)?;
            let shown = relative(context.root, &path);
            (path, shown)
        }
        "user" => (user_memory_file(), "your user memory".to_owned()),
        _ => return Err(invalid("scope must be project or user")),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            invalid(format!("project memory folder cannot be created: {error}"))
        })?;
    }
    let lock = crate::file_lock(&path);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let existing = match std::fs::read_to_string(&path) {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(invalid(format!("cannot read memory: {e}"))),
    };
    let confirm = crate::flag_arg(args, "confirm");
    let next = match mode {
        "append" if !existing.trim().is_empty() && !text.starts_with('\n') => {
            format!("{existing}\n\n{text}")
        }
        "append" => format!("{existing}{text}"),
        "update" | "delete" => {
            let old = if mode == "delete" {
                text.clone()
            } else {
                string_arg(args, "old_text")?
            };
            if old.trim().is_empty() || existing.matches(&old).count() != 1 {
                return Err(invalid("memory text must match exactly once"));
            }
            existing.replacen(&old, if mode == "delete" { "" } else { &text }, 1)
        }
        _ => {
            let notes: Vec<&str> = existing
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect();
            let kept: Vec<&str> = text.lines().map(str::trim).collect();
            let dropped = notes.iter().filter(|line| !kept.contains(line)).count();
            if !notes.is_empty() && dropped > 0 && !confirm {
                return Err(invalid(format!(
                    "replace would erase {dropped} of the {} notes saved in {shown}, so nothing was changed. Use append for a new note, update with old_text to change one note, or delete to remove one. To rewrite the whole file on purpose, repeat with \"confirm\": true; the old notes are then kept in a backup.",
                    notes.len()
                )));
            }
            text
        }
    };
    if next.chars().count() > 64_000 {
        return Err(invalid("project memory is full; shorten the notes"));
    }
    if mode == "append" || next == existing {
        crate::write::atomic_write(&path, &next)?;
        return Ok(format!("saved memory to {shown}"));
    }
    let backup = back_up_memory(&path, &existing)?;
    crate::write::atomic_write(&path, &next)?;
    let backup_shown = if scope == "project" {
        relative(context.root, &backup)
    } else {
        backup.display().to_string()
    };
    Ok(format!(
        "saved memory to {shown}; the previous notes are kept at {backup_shown}"
    ))
}

const MAX_MEMORY_BACKUPS: usize = 20;

fn memory_stamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn back_up_memory(path: &std::path::Path, existing: &str) -> Result<std::path::PathBuf, ToolError> {
    let dir = path
        .parent()
        .ok_or_else(|| invalid("memory cannot be backed up: it has no folder"))?
        .join("memory-backups");
    std::fs::create_dir_all(&dir)
        .map_err(|error| invalid(format!("memory backup folder cannot be created: {error}")))?;
    let stamp = memory_stamp();
    let mut backup = dir.join(format!("memory-{stamp}.md"));
    let mut suffix = 1;
    while backup.exists() {
        backup = dir.join(format!("memory-{stamp}-{suffix}.md"));
        suffix += 1;
    }
    crate::write::atomic_write(&backup, existing)?;
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|error| invalid(format!("memory backup folder cannot be read: {error}")))?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with("memory-")
                && std::path::Path::new(name)
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        })
        .collect();
    names.sort();
    while names.len() > MAX_MEMORY_BACKUPS {
        let oldest = names.remove(0);
        let _ = std::fs::remove_file(dir.join(oldest));
    }
    Ok(backup)
}

pub fn codebase_search(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let query = string_arg(args, "query")?;
    let terms: Vec<String> = query
        .split_whitespace()
        .filter(|term| term.len() > 1)
        .map(str::to_lowercase)
        .take(8)
        .collect();
    if terms.is_empty() {
        return Err(invalid("query must contain a word"));
    }
    let wanted = number_arg(args, "max_results")?.unwrap_or(10).clamp(1, 30);
    let mut hits: Vec<(usize, String)> = Vec::new();
    let mut seen = 0;
    let ignore = crate::ignore_file::Ignore::load(context.root);
    for entry in walkdir::WalkDir::new(context.root)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0
                || (!ignore.is_ignored(entry.path(), entry.file_type().is_dir())
                    && (!entry.file_type().is_dir()
                        || !SKIPPED.contains(&entry.file_name().to_string_lossy().as_ref())))
        })
        .filter_map(Result::ok)
    {
        if seen >= MAX_SEARCH_FILES {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let metadata = entry.metadata().ok();
        if metadata
            .as_ref()
            .is_some_and(|metadata| metadata.len() > 2 * 1024 * 1024)
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        seen += 1;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let mut lines = Vec::new();
        let mut score = 0;
        for (number, line) in text.lines().enumerate() {
            let lower = line.to_lowercase();
            let matches = terms
                .iter()
                .filter(|term| lower.contains(term.as_str()))
                .count();
            if matches > 0 {
                score += matches * 10
                    + terms
                        .iter()
                        .filter(|term| name.contains(term.as_str()))
                        .count();
                lines.push(format!(
                    "{}:{}: {}",
                    relative(context.root, entry.path()),
                    number + 1,
                    line.trim().chars().take(300).collect::<String>()
                ));
            }
        }
        if score > 0 {
            hits.push((
                score,
                lines.into_iter().take(5).collect::<Vec<_>>().join("\n"),
            ));
        }
    }
    hits.sort_by_key(|left| std::cmp::Reverse(left.0));
    if hits.is_empty() {
        return Ok(format!("no code matches {query}"));
    }
    Ok(hits
        .into_iter()
        .take(usize::try_from(wanted).unwrap_or(10))
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n---\n"))
}

fn term_matches(haystack: &str, term: &str) -> bool {
    if haystack.contains(term) {
        return true;
    }
    let stripped = term.strip_suffix('s').filter(|stem| stem.len() >= 3);
    stripped.is_some_and(|stem| haystack.contains(stem))
}

pub fn matching_tools<'a>(
    catalog: &'a [bh_types::ToolSpec],
    query: &str,
) -> Vec<&'a bh_types::ToolSpec> {
    let query = query.trim().to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<_> = catalog
        .iter()
        .filter_map(|tool| {
            let name = tool.name.to_lowercase();
            let description = tool.description.to_lowercase();
            if !terms
                .iter()
                .all(|term| term_matches(&name, term) || term_matches(&description, term))
            {
                return None;
            }
            Some((
                (
                    name != query,
                    !name.starts_with(&query),
                    terms
                        .iter()
                        .filter(|term| !term_matches(&name, term))
                        .count(),
                    &tool.name,
                ),
                tool,
            ))
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    matches.into_iter().take(15).map(|(_, tool)| tool).collect()
}

pub fn tool_search(args: &Value, catalog: &[bh_types::ToolSpec]) -> Result<String, ToolError> {
    let query = string_arg(args, "query")?;
    if query.trim().is_empty() {
        return Err(invalid("query cannot be blank"));
    }
    let found = matching_tools(catalog, &query);
    if found.is_empty() {
        return Ok(format!("no tool matches {query}"));
    }
    Ok(found
        .iter()
        .map(|tool| {
            format!(
                "{}: {}",
                tool.name,
                tool.description.chars().take(240).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

const MAX_TRACKER_ITEMS: usize = 100;
const TRACKER_STATUSES: [&str; 4] = ["pending", "in_progress", "done", "blocked"];

pub fn tracker_read(context: &ToolContext<'_>) -> Result<String, ToolError> {
    let (path, _guard) = lock_tracker(context)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok("no tracked tasks yet; call tracker_write with the tasks".to_owned());
        }
        Err(error) => {
            return Err(invalid(format!(
                "{} cannot be read: {error}",
                relative(context.root, &path)
            )));
        }
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| invalid(format!("the tracker file is not valid JSON: {error}")))?;
    let Some(items) = value.get("items").and_then(Value::as_array) else {
        return Ok("no tracked tasks yet".to_owned());
    };
    if items.is_empty() {
        return Ok("the tracker is empty".to_owned());
    }
    let mut out = String::new();
    validate_graph(items)?;
    for item in items {
        let missing = unmet(items, item);
        if !missing.is_empty() {
            let _ = writeln!(out, "Waiting for {}", missing.join(", "));
        }
        let id = item.get("id").and_then(Value::as_str).unwrap_or("?");
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let notes = item
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let _ = writeln!(out, "[{status}] {id}: {title}");
        if !notes.is_empty() {
            let _ = writeln!(out, "    {notes}");
        }
    }
    Ok(out)
}

pub fn tracker_write(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let items = args
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("items must be an array of tracked tasks"))?;
    if items.len() > MAX_TRACKER_ITEMS {
        return Err(invalid(format!(
            "the tracker holds at most {MAX_TRACKER_ITEMS} tasks"
        )));
    }
    let mut aliases = std::collections::HashMap::new();
    let mut normalized = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .ok_or_else(|| invalid(format!("task {index} needs a title")))?;
        let status = tracker_status(item.get("status").and_then(Value::as_str))?;
        let explicit = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let mut id = explicit.map_or_else(|| slug(title), slug);
        if normalized.iter().any(|known: &Value| known["id"] == id) {
            if explicit.is_some() {
                return Err(invalid(format!("the task id {id} is used more than once")));
            }
            let base = id.clone();
            let mut next = 2;
            while normalized.iter().any(|known: &Value| known["id"] == id) {
                id = format!("{base}-{next}");
                next += 1;
            }
        }
        let notes = item
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(2_000)
            .collect::<String>();
        if let Some(original) = explicit {
            aliases.insert(original, id.clone());
        }
        normalized.push(serde_json::json!({
            "id": id,
            "title": title.chars().take(300).collect::<String>(),
            "status": status,
            "notes": notes,
            "requires":item.get("requires").cloned().unwrap_or_else(||serde_json::json!([])),
        }));
    }
    for item in &mut normalized {
        if let Some(deps) = item["requires"].as_array_mut() {
            for dep in deps {
                if let Some(id) = dep.as_str().and_then(|key| aliases.get(key.trim())) {
                    *dep = Value::String(id.clone());
                }
            }
        }
    }
    let (path, _guard) = lock_tracker(context)?;
    validate_graph(&normalized)?;
    write_tracker(context, &path, &normalized)?;
    let mut summary = format!("saved {} tracked tasks", normalized.len());
    for task in normalized {
        let _ = write!(summary, "\n{}: {}", task["id"], task["title"]);
    }
    Ok(summary)
}

fn dependencies(item: &Value) -> impl Iterator<Item = &str> {
    item["requires"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn unmet<'a>(items: &[Value], item: &'a Value) -> Vec<&'a str> {
    dependencies(item)
        .filter(|id| {
            !items
                .iter()
                .any(|t| t["id"] == *id && t["status"] == "done")
        })
        .collect()
}

fn validate_graph(items: &[Value]) -> Result<(), ToolError> {
    use std::collections::{HashMap, HashSet};
    if items.len() > MAX_TRACKER_ITEMS {
        return Err(invalid("too many tracked tasks"));
    }
    let mut tasks = HashMap::new();
    for task in items {
        let id = string_arg(task, "id")?;
        if tasks.insert(id, task).is_some() {
            return Err(invalid("duplicate task ID"));
        }
        if let Some(deps) = task.get("requires") {
            let list = deps
                .as_array()
                .ok_or_else(|| invalid("requires must be an array"))?;
            if list.len() > items.len()
                || dependencies(task).collect::<HashSet<_>>().len() != list.len()
            {
                return Err(invalid("invalid or duplicate prerequisites"));
            }
        }
    }
    let mut resolved = HashSet::new();
    while resolved.len() < items.len() {
        let before = resolved.len();
        for (id, task) in &tasks {
            if dependencies(task).all(|key| resolved.contains(key)) {
                resolved.insert(id.as_str());
            }
        }
        if before == resolved.len() {
            return Err(invalid("unknown prerequisite or dependency cycle"));
        }
    }
    for task in items {
        if matches!(task["status"].as_str(), Some("in_progress" | "done"))
            && !unmet(items, task).is_empty()
        {
            return Err(invalid(
                "finish prerequisites before starting or completing a task",
            ));
        }
    }
    Ok(())
}

fn render_graph(items: &[Value]) -> String {
    let mut out = String::from("Task <- prerequisites\n");
    for item in items {
        let state = if unmet(items, item).is_empty() {
            item["status"].as_str().unwrap_or("unknown")
        } else {
            "blocked"
        };
        let _ = writeln!(
            out,
            "[{state}] {} <- {} ({})",
            item["id"],
            dependencies(item).collect::<Vec<_>>().join(", "),
            item["title"]
        );
    }
    out
}

pub fn tracker_action(
    context: &ToolContext<'_>,
    name: &str,
    args: &Value,
) -> Result<String, ToolError> {
    let (path, _guard) = lock_tracker(context)?;

    let mut value: Value = match std::fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| invalid(format!("invalid tracker: {e}")))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && name == "tracker_create" => {
            serde_json::json!({"items":[]})
        }
        Err(e) => return Err(invalid(format!("cannot read tracker: {e}"))),
    };
    let items = value
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| invalid("invalid tracker items"))?;
    validate_graph(items)?;
    if name == "tracker_visualize" {
        return Ok(render_graph(items));
    }
    if name == "tracker_create" {
        let title = string_arg(args, "title")?;
        let title = title.trim();
        if title.is_empty() {
            return Err(invalid("empty title"));
        }
        let id = slug(args["id"].as_str().unwrap_or(title));
        items.push(serde_json::json!({"id":id,"title":title.chars().take(300).collect::<String>(),"notes":args["notes"].as_str().unwrap_or_default().chars().take(2000).collect::<String>(),"status":"pending","requires":[]}));
        validate_graph(items)?;
        write_tracker(context, &path, items)?;
        return Ok(format!("created tracked task {id}"));
    }
    let id = string_arg(args, "id")?;
    let index = if let Some(index) = items.iter().position(|item| item["id"] == id) {
        index
    } else {
        let mut matches = items.iter().enumerate().filter(|(_, item)| {
            item["title"].as_str().is_some_and(|title| {
                let full = full_slug(title);
                full.len() > 60 && full == id
            })
        });
        let Some((index, _)) = matches.next() else {
            return Err(invalid(format!(
                "there is no tracked task called {id}; use tracker_read for exact IDs"
            )));
        };
        if matches.next().is_some() {
            return Err(invalid("ambiguous task; use tracker_read for exact IDs"));
        }
        index
    };

    match name {
        "tracker_get" => {
            return Ok(
                serde_json::json!({"task":items[index],"waiting_for":unmet(items,&items[index])})
                    .to_string(),
            );
        }
        "tracker_delete" => {
            items.remove(index);
        }
        "tracker_add_dependency" => {
            let key = string_arg(args, "requires")?;
            let mut deps = dependencies(&items[index])
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if args["remove"] == true {
                deps.retain(|d| d != &key);
            } else if !deps.iter().any(|d| d == &key) {
                deps.push(key);
            }
            items[index]["requires"] = serde_json::json!(deps);
        }
        "tracker_update" => {
            let item = &mut items[index];

            if let Some(status) = args.get("status").and_then(Value::as_str) {
                let status = tracker_status(Some(status))?;
                item["status"] = Value::String(status.to_owned());
            }
            if let Some(title) = args.get("title").and_then(Value::as_str) {
                if title.trim().is_empty() {
                    return Err(invalid("title must not be empty"));
                }
                item["title"] = Value::String(title.chars().take(300).collect());
            }
            if let Some(notes) = args.get("notes").and_then(Value::as_str) {
                item["notes"] = Value::String(notes.chars().take(2_000).collect());
            }
        }
        _ => return Err(invalid("unknown tracker operation")),
    }
    validate_graph(items)?;
    write_tracker(context, &path, items)?;
    Ok(format!("updated tracked task {id}"))
}

fn tracker_status(value: Option<&str>) -> Result<&'static str, ToolError> {
    let value = value.unwrap_or("pending");
    TRACKER_STATUSES
        .iter()
        .copied()
        .find(|status| *status == value)
        .ok_or_else(|| {
            invalid(format!(
                "status must be one of {}",
                TRACKER_STATUSES.join(", ")
            ))
        })
}

fn slug(value: &str) -> String {
    full_slug(value).chars().take(60).collect()
}

fn full_slug(value: &str) -> String {
    let mut out = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_owned();
    if out.is_empty() {
        "task".to_owned()
    } else {
        out
    }
}

fn lock_tracker(
    context: &ToolContext<'_>,
) -> Result<(std::path::PathBuf, std::sync::MutexGuard<'static, ()>), ToolError> {
    const TRACKER: &str = ".barry/tracker.json";
    let expected = resolve(context.root, ".")?.join(TRACKER);
    let acquire = |path: &std::path::Path| {
        crate::file_lock(path)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let guard = acquire(&expected);
    let path = resolve(context.root, TRACKER)?;
    if path == expected {
        return Ok((path, guard));
    }
    drop(guard);
    let guard = acquire(&path);
    Ok((path, guard))
}

fn write_tracker(
    context: &ToolContext<'_>,
    path: &std::path::Path,
    items: &[Value],
) -> Result<(), ToolError> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(|error| {
            invalid(format!(
                "{} cannot be created: {error}",
                relative(context.root, directory)
            ))
        })?;
    }
    let body = serde_json::to_string_pretty(&serde_json::json!({ "items": items }))
        .map_err(|error| invalid(format!("the tracker cannot be encoded: {error}")))?;
    crate::write::atomic_write(path, &body)
}

pub fn user_memory_file() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA")
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    base.join("BarryHarness").join("memory.md")
}

pub fn memory_file(root: &std::path::Path) -> Result<std::path::PathBuf, ToolError> {
    resolve(root, ".barry/memory.md")
}

fn rfc3339(seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolInvalidInput, message)
}

pub fn memory_search(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let query = string_arg(args, "query")?.trim().to_lowercase();
    if query.is_empty() {
        return Err(invalid("query cannot be blank"));
    }
    let mut output = String::new();
    for (scope, path) in [
        ("project", memory_file(context.root)?),
        ("user", user_memory_file()),
    ] {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(invalid(format!("cannot read {scope} memory: {e}"))),
        };
        for (index, line) in text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.to_lowercase().contains(&query))
            .take(50)
        {
            let _ = writeln!(output, "{scope}:{}: {line}", index + 1);
        }
    }
    if output.is_empty() {
        output.push_str("No matching memory entries.");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{civil_from_days, memory_write, rfc3339, tool_search, tracker_read, tracker_write};
    use crate::{Shell, ToolContext};

    fn context(root: &std::path::Path) -> ToolContext<'_> {
        ToolContext {
            session: "extras-test",
            scope: "extras-test",
            root,
            shell: Shell::Auto,
            cancel: CancellationToken::new(),
            output: None,
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("bh-extras-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn project_data_paths_reject_unresolvable_parents() {
        let root = scratch("blocked-parent");
        let context = context(&root);
        assert!(super::memory_file(&root).is_ok());
        std::fs::write(root.join(".barry"), "file").unwrap();
        assert!(super::memory_read(&context).is_err());
        assert!(super::tracker_read(&context).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn an_unknown_memory_mode_is_refused_and_keeps_the_notes() {
        let root = scratch("memory");
        let context = context(&root);
        memory_write(&context, &json!({ "text": "keep me" })).unwrap();
        assert!(memory_write(&context, &json!({ "text": "x", "mode": "Append" })).is_err());
        let saved = std::fs::read_to_string(super::memory_file(&root).unwrap()).unwrap();
        assert_eq!(saved, "keep me");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn replace_refuses_to_drop_notes_and_keeps_a_backup_when_confirmed() {
        let root = scratch("memory-replace");
        let context = context(&root);
        memory_write(&context, &json!({ "text": "[project] first note" })).unwrap();
        memory_write(&context, &json!({ "text": "[project] second note" })).unwrap();
        let before = std::fs::read_to_string(super::memory_file(&root).unwrap()).unwrap();

        let refused = memory_write(
            &context,
            &json!({ "text": "[project] new", "mode": "replace" }),
        )
        .unwrap_err()
        .message;
        assert!(
            refused.contains("would erase 2 of the 2 notes"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(super::memory_file(&root).unwrap()).unwrap(),
            before
        );
        assert!(!root.join(".barry/memory-backups").exists());

        let three = "[project] first note\n[project] second note\n[project] third note";
        memory_write(&context, &json!({ "text": three, "mode": "replace" })).unwrap();
        assert_eq!(
            std::fs::read_to_string(super::memory_file(&root).unwrap()).unwrap(),
            three
        );
        let refus = memory_write(
            &context,
            &json!({ "text": "[project] new", "mode": "replace" }),
        )
        .unwrap_err()
        .message;
        assert!(refus.contains("would erase 3 of the 3 notes"), "{refus}");

        let saved = memory_write(
            &context,
            &json!({ "text": "[project] new", "mode": "replace", "confirm": true }),
        )
        .unwrap();
        assert!(saved.contains("memory-backups"), "{saved}");
        assert_eq!(
            std::fs::read_to_string(super::memory_file(&root).unwrap()).unwrap(),
            "[project] new"
        );
        let mut backups: Vec<String> = std::fs::read_dir(root.join(".barry/memory-backups"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| std::fs::read_to_string(entry.path()).unwrap())
            .collect();
        backups.sort();
        assert_eq!(backups, vec![before, three.to_owned()]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn update_and_delete_keep_a_backup_of_the_previous_notes() {
        let root = scratch("memory-update");
        let context = context(&root);
        memory_write(&context, &json!({ "text": "[project] old note" })).unwrap();
        let saved = memory_write(
            &context,
            &json!({ "text": "[project] new note", "mode": "update", "old_text": "[project] old note" }),
        )
        .unwrap();
        assert!(saved.contains("memory-backups"), "{saved}");
        memory_write(
            &context,
            &json!({ "text": "[project] new note", "mode": "delete" }),
        )
        .unwrap();
        let mut backups: Vec<String> = std::fs::read_dir(root.join(".barry/memory-backups"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| std::fs::read_to_string(entry.path()).unwrap())
            .collect();
        backups.sort();
        assert_eq!(
            backups,
            vec![
                "[project] new note".to_owned(),
                "[project] old note".to_owned()
            ]
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn concurrent_appends_keep_every_task_and_failed_writes_keep_the_graph() {
        let root = scratch("concurrent-graph");
        let start = std::sync::Barrier::new(16);
        std::thread::scope(|scope| {
            for i in 0..16 {
                let root = &root;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    super::tracker_action(
                        &context(root),
                        "tracker_create",
                        &json!({"title":format!("Task {i}")}),
                    )
                    .unwrap();
                });
            }
        });
        let path = root.join(".barry/tracker.json");
        let before = std::fs::read(&path).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&before).unwrap();
        assert_eq!(data["items"].as_array().unwrap().len(), 16);
        let invalid = json!({"items":[{"title":"A","requires":["b"]},{"title":"B","requires":["c"]},{"title":"C","requires":["a"]}]});
        assert!(tracker_write(&context(&root), &invalid).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tracker_resolves_forward_references_to_normalized_ids() {
        let root = tempfile::tempdir().unwrap();
        let ctx = context(root.path());
        tracker_write(
            &ctx,
            &json!({"items":[
                {"title":"UI","requires":["API"]},{"id":"API","title":"Backend"}
            ]}),
        )
        .unwrap();
        let result = super::tracker_action(&ctx, "tracker_get", &json!({"id":"ui"})).unwrap();
        let task: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(task["task"]["requires"], json!(["api"]));
        assert_eq!(task["waiting_for"], json!(["api"]));
    }

    #[test]
    fn long_tracker_ids_are_reported_and_resolved_without_prefix_guessing() {
        let root = scratch("long-tracker");
        let context = context(&root);
        let base = "a".repeat(60);
        let title = format!("{base} second");
        let saved = tracker_write(
            &context,
            &json!({"items":[
                {"title":format!("{base} first")}, {"title":title}
            ]}),
        )
        .unwrap();
        assert!(saved.contains(&format!("{base}-2")));
        super::tracker_action(
            &context,
            "tracker_update",
            &json!({"id":format!("{base}-second"),"status":"done"}),
        )
        .unwrap();
        assert!(
            tracker_read(&context)
                .unwrap()
                .contains(&format!("[done] {base}-2:"))
        );
        assert!(
            super::tracker_action(
                &context,
                "tracker_update",
                &json!({"id":format!("{base}-other"),"status":"done"})
            )
            .is_err()
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn tasks_with_the_same_title_get_distinct_ids() {
        let root = scratch("tracker");
        let context = context(&root);
        tracker_write(
            &context,
            &json!({ "items": [{ "title": "Fix bug" }, { "title": "Fix bug" }] }),
        )
        .unwrap();
        let listing = tracker_read(&context).unwrap();
        assert!(
            listing.contains("fix-bug:") && listing.contains("fix-bug-2:"),
            "{listing}"
        );
        assert!(
            tracker_write(
                &context,
                &json!({ "items": [{ "id": "a", "title": "x" }, { "id": "a", "title": "y" }] }),
            )
            .is_err()
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dates_are_formatted_in_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn civil_dates_round_trip_known_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    }

    #[test]
    fn tool_search_finds_a_configured_tool() {
        let mut catalog = crate::builtins();
        let args = serde_json::json!({"query":"web_search"});
        assert!(
            tool_search(&args, &catalog)
                .unwrap()
                .starts_with("web_search:")
        );
        catalog.retain(|tool| tool.name != "web_search");
        assert!(
            !tool_search(&args, &catalog)
                .unwrap()
                .starts_with("web_search:")
        );
        assert!(super::matching_tools(&catalog, "  ").is_empty());
    }

    #[test]
    fn tool_search_matches_task_words() {
        let catalog = crate::builtins();
        let names = |query: &str| {
            super::matching_tools(&catalog, query)
                .into_iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>()
        };
        assert!(names("run tests").contains(&"test_run".to_owned()));
        assert!(names("run project checks").contains(&"project_check".to_owned()));
        assert!(names("take a screenshot").contains(&"screenshot".to_owned()));
        assert!(
            names("search web")
                .iter()
                .any(|name| name.starts_with("web_search"))
        );
        let text = tool_search(&serde_json::json!({"query":"git push"}), &catalog).unwrap();
        assert!(text.contains("git_push"), "{text}");
    }
}
