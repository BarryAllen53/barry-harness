use std::{fmt::Write as _, time::UNIX_EPOCH};

use bh_types::ErrorCode;
use globset::{Glob, GlobMatcher};
use regex::Regex;
use serde_json::Value;
use walkdir::{DirEntry, WalkDir};

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    optional_string, relative, string_arg,
};

const MAX_ENTRIES: usize = 500;
const MAX_GLOB: usize = 200;
const MAX_GREP: usize = 250;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINE_CHARS: usize = 200;
const SKIPPED: [&str; 16] = [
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

pub fn list_dir(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    check_cancel(context)?;
    let raw = optional_string(args, "path")?.unwrap_or_else(|| ".".to_owned());
    let path = resolve(context.root, &raw)?;
    if !path.is_dir() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{} is not a directory", relative(context.root, &path)),
        ));
    }
    let mut entries = Vec::new();
    let listing = std::fs::read_dir(&path).map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{} cannot be listed: {error}",
                relative(context.root, &path)
            ),
        )
    })?;
    for entry in listing {
        check_cancel(context)?;
        let entry = entry.map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("a directory entry cannot be read: {error}"),
            )
        })?;
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((is_dir, if is_dir { format!("{name}/") } else { name }));
    }
    entries.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
    });
    let total = entries.len();
    if total == 0 {
        return Ok("the folder is empty".to_owned());
    }
    let mut out = String::new();
    for (_, name) in entries.into_iter().take(MAX_ENTRIES) {
        writeln!(out, "{name}").expect("a string write cannot fail");
    }
    if total > MAX_ENTRIES {
        writeln!(out, "[{total} entries, first {MAX_ENTRIES} shown]")
            .expect("a string write cannot fail");
    }
    Ok(out)
}

pub fn glob(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    check_cancel(context)?;
    let pattern = string_arg(args, "pattern")?;
    let matcher = compile(&pattern)?;
    let base = base_of(context, args)?;
    let mut found = Vec::new();
    for entry in walk(&base) {
        check_cancel(context)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = relative(context.root, entry.path());
        let under_base = relative(&base, entry.path());
        if !matcher.is_match(&path) && !matcher.is_match(&under_base) {
            continue;
        }
        let modified = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .unwrap_or(UNIX_EPOCH);
        found.push((modified, path));
    }
    if found.is_empty() {
        return Ok(format!("no files match {pattern}"));
    }
    found.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    let total = found.len();
    let mut out = String::new();
    for (_, path) in found.into_iter().take(MAX_GLOB) {
        writeln!(out, "{path}").expect("a string write cannot fail");
    }
    if total > MAX_GLOB {
        writeln!(out, "[{total} matches, first {MAX_GLOB} shown]")
            .expect("a string write cannot fail");
    }
    Ok(out)
}

pub fn grep(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    check_cancel(context)?;
    let pattern = string_arg(args, "pattern")?;
    let regex = Regex::new(&pattern).map_err(|error| {
        ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("the pattern is not a valid regular expression: {error}"),
        )
    })?;
    let include = optional_string(args, "include")?
        .filter(|filter| !filter.is_empty())
        .map(|filter| compile(&filter))
        .transpose()?;
    let base = base_of(context, args)?;
    let mut out = String::new();
    let mut hits = 0;
    let mut skipped = 0_usize;
    'files: for entry in walk(&base) {
        check_cancel(context)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = relative(context.root, entry.path());
        let under_base = relative(&base, entry.path());
        if include.as_ref().is_some_and(|filter| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !filter.is_match(&path)
                && !filter.is_match(&under_base)
                && !filter.is_match(name.as_ref())
        }) {
            continue;
        }
        if entry
            .metadata()
            .is_ok_and(|metadata| metadata.len() > MAX_FILE_BYTES)
        {
            skipped += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            skipped += 1;
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            skipped += 1;
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if index.is_multiple_of(1024) {
                check_cancel(context)?;
            }
            if !regex.is_match(line) {
                continue;
            }
            let number = index + 1;
            let trimmed = line.trim_end();
            let truncated = trimmed.chars().count() > MAX_LINE_CHARS;
            let line = trimmed.chars().take(MAX_LINE_CHARS).collect::<String>();
            if truncated {
                writeln!(out, "{path}:{number}: {line} [line truncated]")
                    .expect("a string write cannot fail");
            } else {
                writeln!(out, "{path}:{number}: {line}").expect("a string write cannot fail");
            }
            hits += 1;
            if hits >= MAX_GREP {
                writeln!(out, "[stopped at {MAX_GREP} matches]")
                    .expect("a string write cannot fail");
                break 'files;
            }
        }
    }
    if hits == 0 {
        let skipped_note = if skipped > 0 {
            format!(" ({skipped} files were skipped: not UTF-8 or larger than 2 MB)")
        } else {
            String::new()
        };
        return Ok(format!("no matches for {pattern}{skipped_note}"));
    }
    if skipped > 0 {
        writeln!(
            out,
            "[{skipped} files were skipped: not UTF-8 or larger than 2 MB]"
        )
        .expect("a string write cannot fail");
    }
    Ok(out)
}

fn check_cancel(context: &ToolContext<'_>) -> Result<(), ToolError> {
    if context.cancel.is_cancelled() {
        return Err(ToolError::new(
            ErrorCode::Cancelled,
            "the search was cancelled",
        ));
    }
    Ok(())
}

fn compile(pattern: &str) -> Result<GlobMatcher, ToolError> {
    Glob::new(pattern)
        .map(|glob| glob.compile_matcher())
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("the glob is not valid: {error}"),
            )
        })
}

fn base_of(context: &ToolContext<'_>, args: &Value) -> Result<std::path::PathBuf, ToolError> {
    match optional_string(args, "path")?.filter(|raw| !raw.is_empty()) {
        Some(raw) => resolve(context.root, &raw),
        None => resolve(context.root, "."),
    }
}

fn walk(base: &std::path::Path) -> impl Iterator<Item = DirEntry> {
    WalkDir::new(base)
        .into_iter()
        .filter_entry(|entry| !is_skipped(entry))
        .filter_map(Result::ok)
}

fn is_skipped(entry: &DirEntry) -> bool {
    entry.depth() > 0
        && entry.file_type().is_dir()
        && SKIPPED.contains(&entry.file_name().to_string_lossy().as_ref())
}
