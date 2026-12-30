use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use bh_types::ErrorCode;
use globset::{Glob, GlobMatcher};
use ignore::Walk;
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    ignore_file::Ignore,
    optional_string, relative, string_arg,
    walk::{self, Hidden, Options, Skipped},
};

const MAX_ENTRIES: usize = 500;
const MAX_GLOB: usize = 200;
const MAX_GREP: usize = 250;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINE_CHARS: usize = 200;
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
    let mut skipped = Skipped::default();
    let mut found = Vec::new();
    for options in searches(args) {
        let (entries, omitted) = walk::walk(&root_of(context)?, &base, options);
        found = matching_files(context, &base, &matcher, entries)?;
        skipped = omitted;
        if !found.is_empty() {
            break;
        }
    }
    if found.is_empty() {
        let mut note = format!("no files match {pattern}");
        note_omitted(&mut note, args, &skipped);
        return Ok(note);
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

fn matching_files(
    context: &ToolContext<'_>,
    base: &Path,
    matcher: &GlobMatcher,
    entries: Walk,
) -> Result<Vec<(SystemTime, String)>, ToolError> {
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        check_cancel(context)?;
        if !walk::is_file(&entry) {
            continue;
        }
        let path = relative(context.root, entry.path());
        let under_base = relative(base, entry.path());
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
    Ok(found)
}

struct Query {
    regex: Regex,
    include: Option<GlobMatcher>,
    context_lines: usize,
    limit: usize,
}

impl Query {
    fn from_args(args: &Value, pattern: &str) -> Result<Self, ToolError> {
        let literal = bool_arg(args, "literal").unwrap_or(false);
        let ignore_case = !bool_arg(args, "case_sensitive").unwrap_or(true);
        if pattern.trim_end_matches(['\r', '\n']).contains('\n') {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                "grep looks at one line at a time, so a pattern with a line break never matches; search for one of the lines and use context_lines",
            ));
        }
        let source = if literal {
            regex::escape(pattern)
        } else {
            pattern.to_owned()
        };
        let source = if ignore_case && (literal || !source.contains(['\\', '[', '('])) {
            source
                .chars()
                .map(|letter| match letter {
                    'i' | 'I' | 'ı' | 'İ' => "[iIıİ]".to_owned(),
                    other => other.to_string(),
                })
                .collect()
        } else {
            source
        };
        let regex = RegexBuilder::new(&source)
            .case_insensitive(ignore_case)
            .build()
            .map_err(|error| {
                ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    format!(
                        "the pattern is not a valid regular expression; set literal to true to search for it as plain text: {error}"
                    ),
                )
            })?;
        let include = optional_string(args, "include")?
            .filter(|filter| !filter.is_empty())
            .map(|filter| compile(&filter))
            .transpose()?;
        let context_lines = args
            .get("context_lines")
            .and_then(crate::lenient_u64)
            .unwrap_or(0)
            .min(10);
        Ok(Self {
            regex,
            include,
            context_lines: usize::try_from(context_lines).unwrap_or(0),
            limit: limit_arg(args, MAX_GREP, 5_000),
        })
    }

    fn includes(&self, path: &str, under_base: &str, name: &str) -> bool {
        self.include.as_ref().is_none_or(|filter| {
            filter.is_match(path) || filter.is_match(under_base) || filter.is_match(name)
        })
    }
}

#[derive(Default)]
struct Scan {
    out: String,
    hits: usize,
    searched: usize,
    unreadable: usize,
}

impl Scan {
    fn run(
        context: &ToolContext<'_>,
        base: &Path,
        query: &Query,
        entries: Walk,
    ) -> Result<Self, ToolError> {
        let mut scan = Self::default();
        for entry in entries.filter_map(Result::ok) {
            check_cancel(context)?;
            if !walk::is_file(&entry) {
                continue;
            }
            let path = relative(context.root, entry.path());
            let name = entry.file_name().to_string_lossy();
            if !query.includes(&path, &relative(base, entry.path()), &name) {
                continue;
            }
            let oversized = entry
                .metadata()
                .is_ok_and(|metadata| metadata.len() > MAX_FILE_BYTES);
            let text = if oversized {
                None
            } else {
                std::fs::read(entry.path())
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
            };
            let Some(text) = text else {
                scan.unreadable += 1;
                continue;
            };
            scan.searched += 1;
            scan.file(context, &path, &text, query)?;
            if scan.hits >= query.limit {
                writeln!(scan.out, "[stopped at {} matches]", query.limit)
                    .expect("a string write cannot fail");
                break;
            }
        }
        Ok(scan)
    }

    fn file(
        &mut self,
        context: &ToolContext<'_>,
        path: &str,
        text: &str,
        query: &Query,
    ) -> Result<(), ToolError> {
        let lines: Vec<&str> = text.lines().collect();
        let mut printed = 0_usize;
        for (index, line) in lines.iter().enumerate() {
            if index.is_multiple_of(1024) {
                check_cancel(context)?;
            }
            if !query.regex.is_match(line) {
                continue;
            }
            let first = index.saturating_sub(query.context_lines).max(printed);
            let last = (index + query.context_lines).min(lines.len().saturating_sub(1));
            for (shown, line) in lines.iter().enumerate().take(last + 1).skip(first) {
                self.line(path, shown + 1, line, shown == index);
                printed = shown + 1;
            }
            self.hits += 1;
            if self.hits >= query.limit {
                break;
            }
        }
        Ok(())
    }

    fn line(&mut self, path: &str, number: usize, line: &str, matched: bool) {
        let trimmed = line.trim_end();
        let total = trimmed.chars().count();
        let body: String = trimmed.chars().take(MAX_LINE_CHARS).collect();
        let separator = if matched { ':' } else { '-' };
        write!(self.out, "{path}{separator}{number}{separator} {body}")
            .expect("a string write cannot fail");
        if total > MAX_LINE_CHARS {
            write!(
                self.out,
                " [line truncated at {MAX_LINE_CHARS} of {total} characters; read_file offset {number}, limit 1 shows the full line]"
            )
            .expect("a string write cannot fail");
        }
        self.out.push('\n');
    }
}

pub fn grep(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    check_cancel(context)?;
    let pattern = string_arg(args, "pattern")?;
    let query = Query::from_args(args, &pattern)?;
    let base = base_of(context, args)?;
    let mut scan = Scan::default();
    let mut skipped = Skipped::default();
    for options in searches(args) {
        let (entries, omitted) = walk::walk(&root_of(context)?, &base, options);
        scan = Scan::run(context, &base, &query, entries)?;
        skipped = omitted;
        if scan.hits > 0 {
            break;
        }
    }
    if scan.hits == 0 {
        let shown = relative(context.root, &base);
        let shown = if shown.is_empty() { "." } else { &shown };
        let mut note = format!(
            "no matches for {pattern} in {shown} after searching {} files",
            scan.searched
        );
        if scan.unreadable > 0 {
            write!(
                note,
                "; {} binary or oversized files were skipped",
                scan.unreadable
            )
            .expect("a string write cannot fail");
        }
        note_omitted(&mut note, args, &skipped);
        return Ok(note);
    }
    if scan.unreadable > 0 {
        writeln!(
            scan.out,
            "[{} files were skipped: not UTF-8 or larger than 2 MB]",
            scan.unreadable
        )
        .expect("a string write cannot fail");
    }
    Ok(scan.out)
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

fn base_of(context: &ToolContext<'_>, args: &Value) -> Result<PathBuf, ToolError> {
    match optional_string(args, "path")?.filter(|raw| !raw.is_empty()) {
        Some(raw) => resolve(context.root, &raw),
        None => resolve(context.root, "."),
    }
}

fn root_of(context: &ToolContext<'_>) -> Result<PathBuf, ToolError> {
    resolve(context.root, ".")
}

fn searches(args: &Value) -> Vec<Options> {
    let respect_ignore = respects_ignore(args);
    let hidden = match bool_arg(args, "include_hidden") {
        Some(true) => vec![Hidden::Search],
        Some(false) => vec![Hidden::Skip],
        None => vec![Hidden::Skip, Hidden::SearchWithoutSecrets],
    };
    hidden
        .into_iter()
        .map(|hidden| Options {
            hidden,
            respect_ignore,
            max_depth: None,
        })
        .collect()
}

fn respects_ignore(args: &Value) -> bool {
    bool_arg(args, "respect_git_ignore").unwrap_or(true)
}

fn note_omitted(note: &mut String, args: &Value, skipped: &Skipped) {
    if let Some(names) = skipped.describe() {
        write!(note, "; not searched: {names}").expect("a string write cannot fail");
    }
    if respects_ignore(args) {
        note.push_str(
            "; files ignored by .gitignore are left out, set respect_git_ignore to false to include them",
        );
    }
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

    use super::{glob, grep};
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

    #[test]
    fn a_miss_looks_in_hidden_folders_and_names_what_was_left_out() {
        let root = scratch();
        for (name, text) in [
            (".github/ci.txt", "onlyhidden"),
            (".env", "SECRET=onlysecret"),
            ("node_modules/a.txt", "onlypackage"),
            ("src/a.txt", "a.b(c"),
        ] {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), text).unwrap();
        }
        let context = context(&root);
        let search = |args| grep(&context, &args).unwrap();
        assert_eq!(
            search(json!({ "pattern": "onlyhidden" })),
            ".github/ci.txt:1: onlyhidden\n"
        );
        let refused = search(json!({ "pattern": "onlyhidden", "include_hidden": false }));
        assert!(refused.contains("not searched: .env, .github"), "{refused}");
        let secret = search(json!({ "pattern": "onlysecret" }));
        assert!(secret.contains("not searched: .env"), "{secret}");
        let package = search(json!({ "pattern": "onlypackage" }));
        assert!(package.contains("node_modules"), "{package}");
        assert!(package.contains("respect_git_ignore"), "{package}");
        let all = search(json!({ "pattern": "onlypackage", "respect_git_ignore": false }));
        assert!(all.starts_with("node_modules/a.txt:1:"), "{all}");
        assert_eq!(
            glob(&context, &json!({ "pattern": "**/ci.txt" })).unwrap(),
            ".github/ci.txt\n"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn literal_text_needs_no_escaping() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "a.b(c\naxb(c\n").unwrap();
        let context = context(&root);
        let error = grep(&context, &json!({ "pattern": "a.b(c" })).unwrap_err();
        assert!(
            error.message.contains("set literal to true"),
            "{}",
            error.message
        );
        assert_eq!(
            grep(&context, &json!({ "pattern": "a.b(c", "literal": true })).unwrap(),
            "a.txt:1: a.b(c\n"
        );
        std::fs::remove_dir_all(root).ok();
    }
}
