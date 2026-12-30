use std::fmt::Write as _;
use std::{
    collections::BTreeSet,
    io::{Read, Write as _},
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, clip, count, existing, failed, files, invalid, json_data,
    name_of, plain_text, regex, report, size, strings, tool,
};
use crate::{
    flag_arg,
    guard::{ToolError, resolve},
    string_arg,
    write::{dry_run, match_line_endings, store_edit},
};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Write "file_change" "replace_many", "Replace text or a pattern in several named files at once. Nothing is written unless every file succeeds. Use dry_run first.", "paths* l Files to change; find* s Text or pattern; replace* s New text, with $1 for groups when regex is on; regex b Treat find as a pattern; dry_run b Only show what would change", Run::Local(replace_many)),
    tool!(Write "file_change" "copy", "Copy a file inside the project. Refuses to overwrite unless asked.", "path* s File; to* s New path; overwrite b Replace an existing file", Run::Local(copy)),
    tool!(Write "file_change" "move", "Move or rename a file inside the project. Refuses to overwrite.", "path* s File; to* s New path", Run::Local(shift)),
    tool!(Write "file_change" "append", "Add text to the end of a file without rereading it, creating the file when it is missing.", "path* s File; text* s Text to add", Run::Local(append)),
    tool!(Write "file_change" "insert_lines", "Insert text after a line number. Line 0 is the top.", "path* s File; line* i Insert after this line; text* s Text to insert; expect s Text the line must contain, to be safe", Run::Local(insert)),
    tool!(Write "file_change" "delete_lines", "Delete a line range.", "path* s File; start* i First line; end* i Last line; expect* s Text the first line must contain, to be safe", Run::Local(delete)),
    tool!(Write "file_change" "move_lines", "Move a line range to another place in the same file.", "path* s File; start* i First line; end* i Last line; line* i Put it after this line; expect* s Text the first line must contain, to be safe", Run::Local(move_lines)),
    tool!(Write "file_change" "sort_lines", "Sort a line range or a whole file, optionally without duplicates.", "path* s File; start i First line, default 1; end i Last line, default the end; unique b Drop repeated lines; ignore_case b Ignore letter case; dry_run b Only show what would change", Run::Local(sort)),
    tool!(Write "file_change" "normalize", "Fix line endings, trailing spaces, byte order marks and the final newline in named files.", "paths* l Files; line_endings keep|lf|crlf Default keep; trailing_spaces b Also remove spaces at line ends; dry_run b Only show what would change", Run::Local(normalize)),
    tool!(Write "file_change" "json_set", "Set one value in a JSON file by pointer, keeping key order and indentation.", "path* s JSON file; pointer* s Place such as /scripts/test; value* s New value written as JSON; dry_run b Only show what would change", Run::Local(json_set)),
    tool!(Write "file_change" "json_remove", "Remove one key or item from a JSON file by pointer.", "path* s JSON file; pointer* s Place such as /scripts/test; dry_run b Only show what would change", Run::Local(json_remove)),
    tool!(Write "file_change" "zip", "Pack project files into a new ZIP archive.", "paths* l Files and folders; to* s New archive", Run::Local(pack)),
    tool!(Write "file_change" "unzip", "Unpack a ZIP archive into a new or empty project folder, refusing unsafe names.", "path* s Archive; to* s Folder", Run::Local(unpack)),
];

struct Change {
    path: PathBuf,
    name: String,
    old: String,
    new: String,
}

pub(super) fn target(context: &ToolContext<'_>, raw: &str) -> Result<PathBuf, ToolError> {
    let path = resolve(context.root, raw)?;
    crate::ignore_file::refuse(context.root, &path)?;
    let name = name_of(context, &path);
    if name == ".git" || name.starts_with(".git/") {
        return Err(ToolError::new(
            bh_types::ErrorCode::PolicyDenied,
            "files inside .git are not changed",
        ));
    }
    Ok(path)
}

fn locked<T>(path: &Path, work: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    let _lock = crate::file_lock(path)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    work()
}

fn save(context: &ToolContext<'_>, changes: &[Change], args: &Value) -> Outcome {
    let changes: Vec<&Change> = changes
        .iter()
        .filter(|change| change.old != change.new)
        .collect();
    if changes.is_empty() {
        return Ok("Nothing to change.".to_owned());
    }
    for change in &changes {
        crate::syntax::check(&change.path, &change.new).map_err(|error| {
            ToolError::new(
                error.code,
                format!("{}: {}; nothing was written", change.name, error.message),
            )
        })?;
    }
    if dry_run(args)? {
        let shown: Vec<String> = changes
            .iter()
            .map(|change| crate::preview::unified(&change.name, &change.old, &change.new))
            .collect();
        return Ok(format!(
            "{} files would change. Nothing was written.\n{}",
            changes.len(),
            shown.join("\n")
        ));
    }
    let mut done = Vec::new();
    for change in &changes {
        super::check(context)?;
        locked(&change.path, || {
            let known = crate::was_read(context.scope, &change.path, &change.old);
            if plain_text(&change.path)? != change.old {
                return Err(failed(format!(
                    "{} changed while this ran. Already written: {}",
                    change.name,
                    if done.is_empty() {
                        "nothing".to_owned()
                    } else {
                        done.join(", ")
                    }
                )));
            }
            store_edit(context, &change.path, &change.new, known)
        })?;
        done.push(change.name.clone());
    }
    Ok(format!("Changed {}", done.join(", ")))
}

pub(super) fn change(
    context: &ToolContext<'_>,
    args: &Value,
    edit: impl FnOnce(&str) -> Outcome,
) -> Outcome {
    let path = existing(context, args, "path")?;
    target(context, &string_arg(args, "path")?)?;
    let old = plain_text(&path)?;
    let new = edit(&old)?;
    let name = name_of(context, &path);
    save(
        context,
        &[Change {
            path,
            name,
            old,
            new,
        }],
        args,
    )
}

fn named(
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<Vec<(PathBuf, String, String)>, ToolError> {
    let paths = strings(args, "paths");
    if paths.is_empty() || paths.len() > 200 {
        return Err(invalid("paths must name 1 to 200 files"));
    }
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for raw in paths {
        super::check(context)?;
        let path = target(context, &raw)?;
        if !path.is_file() {
            return Err(invalid(format!(
                "{raw} is not a file in this project; nothing was written"
            )));
        }
        if seen.insert(path.clone()) {
            let text = plain_text(&path)
                .map_err(|error| ToolError::new(error.code, format!("{raw}: {}", error.message)))?;
            found.push((path, raw, text));
        }
    }
    Ok(found)
}

fn replace_many(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let find = string_arg(args, "find")?;
    if find.is_empty() {
        return Err(invalid("find must not be empty"));
    }
    let new = string_arg(args, "replace")?;
    let pattern = flag_arg(args, "regex").then(|| regex(&find)).transpose()?;
    let mut changes = Vec::new();
    let mut rows = Vec::new();
    let mut without = Vec::new();
    for (path, name, old) in named(context, args)? {
        let (times, edited) = if let Some(pattern) = &pattern {
            (
                pattern.find_iter(&old).count(),
                pattern.replace_all(&old, new.as_str()).into_owned(),
            )
        } else {
            let find = match_line_endings(&old, &find);
            (
                old.matches(&find).count(),
                old.replace(&find, &match_line_endings(&old, &new)),
            )
        };
        if times == 0 {
            without.push(name);
            continue;
        }
        rows.push(format!("{times} in {name}"));
        changes.push(Change {
            path,
            name,
            old,
            new: edited,
        });
    }
    if changes.is_empty() {
        return Err(invalid(
            "find does not appear in any of these files; nothing was written",
        ));
    }
    let mut text = save(context, &changes, args)?;
    text.push('\n');
    text.push_str(&report("files with matches", &rows, 200));
    if !without.is_empty() {
        let _ = write!(text, "\nNo match in {}", without.join(", "));
    }
    Ok(text)
}

pub(super) fn fresh(
    context: &ToolContext<'_>,
    args: &Value,
    overwrite: bool,
) -> Result<PathBuf, ToolError> {
    let raw = string_arg(args, "to")?;
    let path = target(context, &raw)?;
    if path.exists() && !(overwrite && path.is_file()) {
        return Err(invalid(format!(
            "{raw} already exists; nothing was changed"
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| failed(error.to_string()))?;
    }
    Ok(path)
}

fn copy(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let from = existing(context, args, "path")?;
    let to = fresh(context, args, flag_arg(args, "overwrite"))?;
    if from == to {
        return Err(invalid("path and to are the same file"));
    }
    let bytes = locked(&to, || {
        std::fs::copy(&from, &to).map_err(|error| failed(error.to_string()))
    })?;
    crate::cache::invalidate(&to);
    Ok(format!(
        "Copied {} to {}",
        size(bytes),
        name_of(context, &to)
    ))
}

fn shift(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let from = existing(context, args, "path")?;
    target(context, &string_arg(args, "path")?)?;
    let raw = string_arg(args, "to")?;
    let same = target(context, &raw).is_ok_and(|to| {
        to.to_string_lossy().to_lowercase() == from.to_string_lossy().to_lowercase()
    });
    let to = if same {
        super::root(context)?.join(&raw)
    } else {
        fresh(context, args, false)?
    };
    let known = std::fs::read_to_string(&from)
        .ok()
        .filter(|text| crate::was_read(context.scope, &from, text));
    std::fs::rename(&from, &to).map_err(|error| failed(error.to_string()))?;
    crate::cache::invalidate(&from);
    crate::cache::invalidate(&to);
    if let Some(text) = known {
        crate::note_write(context.scope, &to, &text);
    }
    Ok(format!(
        "Moved {} to {}. Update what refers to the old path.",
        name_of(context, &from),
        name_of(context, &to)
    ))
}

fn append(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = target(context, &string_arg(args, "path")?)?;
    let added = string_arg(args, "text")?;
    if path.is_dir() {
        return Err(invalid("path is a folder"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| failed(error.to_string()))?;
    }
    locked(&path, || {
        let old = if path.exists() {
            plain_text(&path)?
        } else {
            String::new()
        };
        let known = old.is_empty() || crate::was_read(context.scope, &path, &old);
        let mut new = old.clone();
        if !new.is_empty() && !new.ends_with('\n') {
            new.push_str(if old.contains("\r\n") { "\r\n" } else { "\n" });
        }
        new.push_str(&match_line_endings(&old, &added));
        store_edit(context, &path, &new, known)?;
        Ok(format!(
            "Added {} lines to {}",
            added.lines().count(),
            name_of(context, &path)
        ))
    })
}

fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn range(args: &Value, total: usize) -> Result<(usize, usize), ToolError> {
    let start = count(args, "start", 1)?;
    let end = count(args, "end", total)?;
    if start == 0 || start > end || end > total {
        return Err(invalid(format!(
            "the file has {total} lines; give a start and end inside it"
        )));
    }
    Ok((start - 1, end))
}

fn expected(args: &Value, line: &str) -> Result<(), ToolError> {
    match args["expect"].as_str() {
        Some(text) if text.trim().is_empty() || !line.contains(text.trim()) => {
            Err(invalid(format!(
                "the line is {:?}, not what expect says; nothing was written",
                clip(line)
            )))
        }
        _ => Ok(()),
    }
}

fn closed(text: &str, new: &str) -> String {
    let mut new = match_line_endings(text, new);
    if !new.ends_with('\n') {
        new.push_str(if text.contains("\r\n") { "\r\n" } else { "\n" });
    }
    new
}

fn insert(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let after = count(args, "line", 0)?;
    let added = string_arg(args, "text")?;
    change(context, args, |old| {
        let lines = split(old);
        if after > lines.len() {
            return Err(invalid(format!("the file has {} lines", lines.len())));
        }
        if after > 0 {
            expected(args, lines[after - 1])?;
        }
        let mut new = lines[..after].concat();
        if !new.is_empty() && !new.ends_with('\n') {
            new.push_str(if old.contains("\r\n") { "\r\n" } else { "\n" });
        }
        new.push_str(&closed(old, &added));
        new.push_str(&lines[after..].concat());
        Ok(new)
    })
}

fn delete(context: &ToolContext<'_>, args: &Value) -> Outcome {
    change(context, args, |old| {
        let lines = split(old);
        let (start, end) = range(args, lines.len())?;
        expected(args, lines[start])?;
        Ok(lines[..start].concat() + &lines[end..].concat())
    })
}

fn move_lines(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let after = count(args, "line", 0)?;
    change(context, args, |old| {
        let whole = closed(old, old);
        let lines = split(&whole);
        let (start, end) = range(args, lines.len())?;
        expected(args, lines[start])?;
        if after > lines.len() || (after > start && after < end) {
            return Err(invalid(
                "line must be in the file and outside the moved range",
            ));
        }
        let block = lines[start..end].concat();
        let mut new = String::with_capacity(whole.len());
        for (index, line) in lines.iter().enumerate() {
            if index == after {
                new.push_str(&block);
            }
            if !(start..end).contains(&index) {
                new.push_str(line);
            }
        }
        if after == lines.len() {
            new.push_str(&block);
        }
        Ok(new)
    })
}

fn sort(context: &ToolContext<'_>, args: &Value) -> Outcome {
    change(context, args, |old| {
        let whole = closed(old, old);
        let lines = split(&whole);
        let (start, end) = range(args, lines.len())?;
        let fold = flag_arg(args, "ignore_case");
        let key = |line: &str| {
            if fold {
                line.to_lowercase()
            } else {
                line.to_owned()
            }
        };
        let mut chosen = lines[start..end].to_vec();
        chosen.sort_by_key(|line| key(line));
        if flag_arg(args, "unique") {
            chosen.dedup_by_key(|line| key(line));
        }
        Ok(lines[..start].concat() + &chosen.concat() + &lines[end..].concat())
    })
}

fn normalize(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let endings = args["line_endings"].as_str().unwrap_or("keep");
    let trim = flag_arg(args, "trailing_spaces");
    let changes: Vec<Change> = named(context, args)?
        .into_iter()
        .map(|(path, name, old)| {
            let windows = match endings {
                "lf" => false,
                "crlf" => true,
                _ => old.matches("\r\n").count() * 2 > old.matches('\n').count(),
            };
            let ending = if windows { "\r\n" } else { "\n" };
            let mut new = String::with_capacity(old.len());
            for line in old.trim_start_matches('\u{feff}').lines() {
                new.push_str(if trim { line.trim_end() } else { line });
                new.push_str(ending);
            }
            Change {
                path,
                name,
                old,
                new,
            }
        })
        .collect();
    save(context, &changes, args)
}

fn json_set(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let pointer = string_arg(args, "pointer")?;
    let raw = string_arg(args, "value")?;
    serde_json::from_str::<Value>(&raw).map_err(|error| {
        invalid(format!(
            "value is not JSON; put quotes around text: {error}"
        ))
    })?;
    change(context, args, |old| {
        json_data::rewrite(old, &pointer, Some(raw.trim()))
    })
}

fn json_remove(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let pointer = string_arg(args, "pointer")?;
    change(context, args, |old| json_data::rewrite(old, &pointer, None))
}

fn pack(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let raw = strings(args, "paths");
    if raw.is_empty() {
        return Err(invalid("paths must name at least one file or folder"));
    }
    let mut chosen = BTreeSet::new();
    for path in &raw {
        chosen.extend(files(context, &serde_json::json!({"path": path}))?);
    }
    let to = fresh(context, args, false)?;
    chosen.remove(&to);
    let parent = to.parent().ok_or_else(|| invalid("to needs a folder"))?;
    let mut staged =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| failed(error.to_string()))?;
    let mut writer = zip::ZipWriter::new(staged.as_file_mut());
    let options = zip::write::SimpleFileOptions::default();
    for path in &chosen {
        super::check(context)?;
        writer
            .start_file(name_of(context, path), options)
            .map_err(|error| failed(error.to_string()))?;
        let mut file = std::fs::File::open(path).map_err(|error| failed(error.to_string()))?;
        std::io::copy(&mut file, &mut writer).map_err(|error| failed(error.to_string()))?;
    }
    writer
        .finish()
        .map_err(|error| failed(error.to_string()))?
        .flush()
        .map_err(|error| failed(error.to_string()))?;
    staged
        .persist_noclobber(&to)
        .map_err(|error| failed(error.to_string()))?;
    let bytes = to.metadata().map_or(0, |data| data.len());
    Ok(format!(
        "Packed {} files into {} ({}). Environment files and ignored files are left out.",
        chosen.len(),
        name_of(context, &to),
        size(bytes)
    ))
}

fn unpack(context: &ToolContext<'_>, args: &Value) -> Outcome {
    const MOST_BYTES: u64 = 512 * 1024 * 1024;
    const MOST_FILES: usize = 20_000;
    let from = existing(context, args, "path")?;
    let to = target(context, &string_arg(args, "to")?)?;
    if to.exists() && !std::fs::read_dir(&to).is_ok_and(|mut entries| entries.next().is_none()) {
        return Err(invalid("to must be a new or empty folder"));
    }
    let file = std::fs::File::open(&from).map_err(|error| failed(error.to_string()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| invalid(format!("not a readable ZIP archive: {error}")))?;
    if archive.len() > MOST_FILES {
        return Err(invalid("the archive holds more than 20000 entries"));
    }
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| failed(error.to_string()))?;
        if entry.enclosed_name().is_none() || entry.is_symlink() {
            return Err(invalid(format!(
                "the archive holds an unsafe name at entry {}",
                index + 1
            )));
        }
    }
    let mut left = MOST_BYTES;
    let mut total = 0;
    for index in 0..archive.len() {
        super::check(context)?;
        let mut entry = archive
            .by_index(index)
            .map_err(|error| failed(error.to_string()))?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        let place = to.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&place).map_err(|error| failed(error.to_string()))?;
            continue;
        }
        if let Some(parent) = place.parent() {
            std::fs::create_dir_all(parent).map_err(|error| failed(error.to_string()))?;
        }
        let mut file =
            std::fs::File::create_new(&place).map_err(|error| failed(error.to_string()))?;
        let written = std::io::copy(&mut Read::by_ref(&mut entry).take(left + 1), &mut file)
            .map_err(|error| failed(error.to_string()))?;
        if written > left {
            return Err(failed(format!(
                "the archive unpacks to more than 512 MiB, so it was stopped; remove {}",
                name_of(context, &to)
            )));
        }
        left -= written;
        total += 1;
    }
    Ok(format!(
        "Unpacked {total} files into {}",
        name_of(context, &to)
    ))
}
