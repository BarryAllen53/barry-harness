use std::{fmt::Write as _, time::UNIX_EPOCH};

use bh_types::ErrorCode;
use globset::{Glob, GlobMatcher};
use regex::RegexBuilder;
use serde_json::Value;
use walkdir::{DirEntry, WalkDir};

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    ignore_file::Ignore,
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
    let ignore = Ignore::load(context.root);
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
        if ignore.is_ignored(&entry.path(), is_dir) {
            continue;
        }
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
    let limit = limit_arg(args, MAX_GLOB, 2_000);
    let options = WalkOptions::from_args(args);
    let mut found = Vec::new();
    for entry in walk(&base, options, Ignore::load(context.root)) {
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
    for (_, path) in found.into_iter().take(limit) {
        writeln!(out, "{path}").expect("a string write cannot fail");
    }
    if total > limit {
        writeln!(out, "[{total} matches, first {limit} shown]")
            .expect("a string write cannot fail");
    }
    Ok(out)
}

#[allow(clippy::too_many_lines)]
pub fn grep(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    check_cancel(context)?;
    let pattern = string_arg(args, "pattern")?;
    let case_sensitive = bool_arg(args, "case_sensitive").unwrap_or(true);
    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|error| {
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
    let options = WalkOptions::from_args(args);
    let context_lines = usize::try_from(
        args.get("context_lines")
            .and_then(crate::lenient_u64)
            .unwrap_or(0)
            .min(10),
    )
    .unwrap_or(0);
    let limit = limit_arg(args, MAX_GREP, 5_000);
    let mut out = String::new();
    let mut hits = 0;
    let mut searched = 0_usize;
    let mut skipped = 0_usize;
    'files: for entry in walk(&base, options, Ignore::load(context.root)) {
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
        searched += 1;
        let lines: Vec<&str> = text.lines().collect();
        let mut printed = 0_usize;
        for (index, line) in lines.iter().enumerate() {
            if index.is_multiple_of(1024) {
                check_cancel(context)?;
            }
            if !regex.is_match(line) {
                continue;
            }
            let first = index.saturating_sub(context_lines);
            let last = (index + context_lines).min(lines.len().saturating_sub(1));
            for (offset, context_line) in lines[first..=last].iter().enumerate() {
                let context_index = first + offset;
                if context_index < printed {
                    continue;
                }
                printed = context_index + 1;
                let number = context_index + 1;
                let trimmed = context_line.trim_end();
                let truncated = trimmed.chars().count() > MAX_LINE_CHARS;
                let body = trimmed.chars().take(MAX_LINE_CHARS).collect::<String>();
                let separator = if context_index == index { ':' } else { '-' };
                if truncated {
                    let total = trimmed.chars().count();
                    writeln!(
                        out,
                        "{path}{separator}{number}{separator} {body} [line truncated at {MAX_LINE_CHARS} of {total} characters; read_file offset {number}, limit 1 shows the full line]"
                    )
                    .expect("a string write cannot fail");
                } else {
                    writeln!(out, "{path}{separator}{number}{separator} {body}")
                        .expect("a string write cannot fail");
                }
            }
            hits += 1;
            if hits >= limit {
                writeln!(out, "[stopped at {limit} matches]").expect("a string write cannot fail");
                break 'files;
            }
        }
    }
    if hits == 0 {
        let shown = relative(context.root, &base);
        let where_ = if shown.is_empty() {
            "."
        } else {
            shown.as_str()
        };
        let mut note =
            format!("no matches for {pattern} in {where_} after searching {searched} files");
        if skipped > 0 {
            write!(note, "; {skipped} binary or oversized files were skipped")
                .expect("a string write cannot fail");
        }
        return Ok(note);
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

#[derive(Clone, Copy)]
struct WalkOptions {
    include_hidden: bool,
    respect_git_ignore: bool,
}

impl WalkOptions {
    fn from_args(args: &Value) -> Self {
        Self {
            include_hidden: bool_arg(args, "include_hidden").unwrap_or(false),
            respect_git_ignore: bool_arg(args, "respect_git_ignore").unwrap_or(true),
        }
    }
}

fn walk(
    base: &std::path::Path,
    options: WalkOptions,
    ignore: Ignore,
) -> impl Iterator<Item = DirEntry> {
    WalkDir::new(base)
        .into_iter()
        .filter_entry(move |entry| {
            !is_skipped(entry, options)
                && !ignore.is_ignored(entry.path(), entry.file_type().is_dir())
        })
        .filter_map(Result::ok)
}

fn is_skipped(entry: &DirEntry, options: WalkOptions) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    let name = entry.file_name().to_string_lossy();
    if name == ".git" {
        return true;
    }
    if !options.include_hidden && name.starts_with('.') {
        return true;
    }
    options.respect_git_ignore && entry.file_type().is_dir() && SKIPPED.contains(&name.as_ref())
}

fn limit_arg(args: &Value, default: usize, maximum: usize) -> usize {
    let fallback = u64::try_from(default).unwrap_or(u64::MAX);
    let ceiling = u64::try_from(maximum).unwrap_or(u64::MAX);
    let value = args
        .get("limit")
        .and_then(crate::lenient_u64)
        .unwrap_or(fallback)
        .clamp(1, ceiling);
    usize::try_from(value).unwrap_or(default)
}

fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(crate::lenient_bool)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::grep;
    use crate::{Shell, ToolContext};

    fn scratch() -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "bh-search-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn context(root: &std::path::Path) -> ToolContext<'_> {
        ToolContext {
            session: "search-test",
            scope: "search-test",
            root,
            shell: Shell::Auto,
            cancel: CancellationToken::new(),
            output: None,
        }
    }

    #[test]
    fn a_search_without_matches_says_where_it_looked_and_what_it_skipped() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "hello\n").unwrap();
        std::fs::write(root.join("binary.bin"), [0xff, 0x00, 0xfe]).unwrap();
        let output = grep(&context(&root), &json!({ "pattern": "missing" })).unwrap();
        assert!(output.contains("no matches for missing in ."), "{output}");
        assert!(output.contains("after searching 1 files"), "{output}");
        assert!(
            output.contains("binary or oversized files were skipped"),
            "{output}"
        );
        std::fs::remove_dir_all(root).ok();
    }
}
