use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    string_arg,
};

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const ADD: &str = "*** Add File:";
const DELETE: &str = "*** Delete File:";
const UPDATE: &str = "*** Update File:";
const MOVE: &str = "*** Move to:";
const EOF: &str = "*** End of File";

#[derive(Debug)]
enum Operation {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

#[derive(Debug, Default)]
struct Hunk {
    anchor: Option<String>,
    lines: Vec<(char, String)>,
    at_eof: bool,
}

impl Hunk {
    fn text(&self) -> String {
        let mut text = "@@".to_owned();
        if let Some(anchor) = &self.anchor {
            text.extend([" ", anchor]);
        }
        text.push('\n');
        for (prefix, line) in &self.lines {
            text.push(*prefix);
            text.extend([line.as_str(), "\n"]);
        }
        if self.at_eof {
            text.extend([EOF, "\n"]);
        }
        text
    }
}

#[allow(clippy::too_many_lines)]
pub fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let patch = string_arg(args, "patch")?;
    let operations = parse(&from_unified(&patch)).map_err(invalid)?;
    if operations.is_empty() {
        return Err(invalid("the patch has no file sections"));
    }
    let mut locks = Vec::new();
    for op in &operations {
        let (source, destination) = match op {
            Operation::Add { path, .. } | Operation::Delete { path } => (path, None),
            Operation::Update { path, move_to, .. } => (path, move_to.as_ref()),
        };
        for raw in std::iter::once(source).chain(destination) {
            locks.push(crate::file_lock(&resolve(context.root, raw)?));
        }
    }
    locks.sort_unstable_by_key(|lock| std::ptr::from_ref(*lock));
    locks.dedup_by_key(|lock| std::ptr::from_ref(*lock));
    let _guards: Vec<_> = locks
        .into_iter()
        .map(|lock| {
            lock.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
        .collect();
    let mut overlay: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    let mut unread: BTreeMap<PathBuf, [u8; 32]> = BTreeMap::new();
    let mut touched: Vec<String> = Vec::new();
    for operation in operations {
        match operation {
            Operation::Add { path, lines } => {
                let target = resolve(context.root, &path)?;
                if staged(&overlay, &target)?.is_some() {
                    return Err(invalid(format!("{path} already exists")));
                }
                let mut body = join(&lines);
                if !body.is_empty() {
                    body.push('\n');
                }
                overlay.insert(target, Some(body));
                touched.push(format!("added {path}"));
            }
            Operation::Delete { path } => {
                let target = resolve(context.root, &path)?;
                if staged_checked(context, &overlay, &target, &path, "deleting")?.is_none() {
                    return Err(invalid(format!("{path} does not exist")));
                }
                overlay.insert(target, None);
                touched.push(format!("deleted {path}"));
            }
            Operation::Update {
                path,
                move_to,
                hunks,
            } => {
                let target = resolve(context.root, &path)?;
                let exact = match staged(&overlay, &target)? {
                    Some(text)
                        if !overlay.contains_key(&target)
                            && !crate::was_read(context.scope, &target, &text)
                            && matches_exactly(&text, &hunks) =>
                    {
                        crate::ignore_file::refuse(context.root, &target)?;
                        unread.insert(target.clone(), crate::content_digest(&text));
                        Some(text)
                    }
                    _ => None,
                };
                let body = match exact {
                    Some(text) => Some(text),
                    None => staged_checked(context, &overlay, &target, &path, "patching")?,
                };
                let Some(mut body) = body else {
                    return Err(invalid(format!("{path} does not exist")));
                };
                apply_hunks(&mut body, &hunks)
                    .map_err(|message| invalid(format!("{path}: {message}")))?;
                let destination = if let Some(destination) = move_to {
                    let next = resolve(context.root, &destination)?;
                    if staged(&overlay, &next)?.is_some() {
                        return Err(invalid(format!("{destination} already exists")));
                    }
                    if let Some(digest) = unread.get(&target).copied() {
                        unread.insert(next.clone(), digest);
                    }
                    overlay.insert(target, None);
                    touched.push(format!("moved {path} to {destination}"));
                    next
                } else {
                    touched.push(format!("updated {path}"));
                    target
                };
                overlay.insert(destination, Some(body));
            }
        }
    }
    for (path, body) in &overlay {
        if let Some(body) = body {
            crate::syntax::check(path, body)?;
        }
    }
    if crate::write::dry_run(args)? {
        return Ok(format!(
            "Validated patch. No files changed. {}",
            touched.join("; ")
        ));
    }
    commit(context, &overlay, &unread)?;
    Ok(format!("{}.", touched.join("; ")))
}

fn install(path: &Path, file: Option<tempfile::NamedTempFile>) -> std::io::Result<()> {
    if let Some(file) = file {
        file.persist(path).map_err(|e| e.error)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn commit(
    context: &ToolContext<'_>,
    overlay: &BTreeMap<PathBuf, Option<String>>,
    unread: &BTreeMap<PathBuf, [u8; 32]>,
) -> Result<(), ToolError> {
    let mut prepared = Vec::new();
    for (path, body) in overlay {
        let fail = |e: std::io::Error| crate::write::io_error(path, &e);
        let backup = match std::fs::read_to_string(path) {
            Ok(old) => {
                let current = unread.get(path).map_or_else(
                    || crate::was_read(context.scope, path, &old),
                    |digest| *digest == crate::content_digest(&old),
                );
                if !current {
                    return Err(invalid(format!(
                        "{} changed before the patch could be applied",
                        path.display()
                    )));
                }
                Some(crate::write::stage(path, &old).map_err(fail)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(fail(e)),
        };
        if backup.is_none() && body.is_none() {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(fail)?;
        }
        let next = body
            .as_ref()
            .map(|text| crate::write::stage(path, text))
            .transpose()
            .map_err(fail)?;
        prepared.push((path.as_path(), next, backup));
    }
    install_all(prepared)?;
    for (path, body) in overlay {
        if let Some(text) = body
            && !unread.contains_key(path)
        {
            crate::note_write(context.scope, path, text);
        }
        crate::cache::invalidate(path);
    }
    Ok(())
}

fn install_all(
    prepared: Vec<(
        &Path,
        Option<tempfile::NamedTempFile>,
        Option<tempfile::NamedTempFile>,
    )>,
) -> Result<(), ToolError> {
    let mut applied = Vec::new();
    for (path, next, backup) in prepared {
        if let Err(error) = install(path, next) {
            let mut message = format!("{}: {error}", path.display());
            for (prior, original) in applied.into_iter().rev() {
                if let Err(e) = install(prior, original) {
                    use std::fmt::Write as _;
                    let _ = write!(message, "; rollback failed for {}: {e}", prior.display());
                }
            }
            return Err(ToolError::new(bh_types::ErrorCode::ToolFailed, message));
        }
        applied.push((path, backup));
    }
    Ok(())
}

fn staged_checked(
    context: &ToolContext<'_>,
    overlay: &BTreeMap<PathBuf, Option<String>>,
    path: &Path,
    name: &str,
    action: &str,
) -> Result<Option<String>, ToolError> {
    let body = staged(overlay, path)?;
    if !overlay.contains_key(path)
        && let Some(text) = &body
        && !crate::was_read(context.scope, path, text)
    {
        return Err(crate::write::changed_error(
            context,
            path,
            name,
            text.len(),
            action,
        ));
    }
    Ok(body)
}

fn staged(
    overlay: &BTreeMap<PathBuf, Option<String>>,
    path: &Path,
) -> Result<Option<String>, ToolError> {
    if let Some(entry) = overlay.get(path) {
        return Ok(entry.clone());
    }
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("{} cannot be read: {error}", path.display()),
        )),
    }
}

fn unified_name(line: &str) -> Option<String> {
    let name = line
        .split('\t')
        .next()
        .unwrap_or(line)
        .trim()
        .trim_matches('"');
    (name != "/dev/null").then(|| {
        name.strip_prefix("a/")
            .or_else(|| name.strip_prefix("b/"))
            .unwrap_or(name)
            .to_owned()
    })
}

pub fn from_unified(patch: &str) -> std::borrow::Cow<'_, str> {
    if patch.contains(BEGIN) || !patch.contains("+++ ") || !patch.contains("@@ ") {
        return patch.into();
    }
    let lines: Vec<&str> = patch
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let mut text = format!("{BEGIN}\n");
    let mut at = 0;
    let mut deleting = false;
    let mut left = (0_usize, 0_usize);
    while at < lines.len() {
        let line = lines[at];
        at += 1;
        if left == (0, 0) {
            if let (Some(old), Some(new)) = (
                line.strip_prefix("--- "),
                lines.get(at).and_then(|next| next.strip_prefix("+++ ")),
            ) {
                at += 1;
                deleting = false;
                match (unified_name(old), unified_name(new)) {
                    (None, Some(new)) => text.extend([ADD, " ", &new, "\n"]),
                    (Some(old), None) => {
                        deleting = true;
                        text.extend([DELETE, " ", &old, "\n"]);
                    }
                    (Some(old), Some(new)) => {
                        text.extend([UPDATE, " ", &old, "\n"]);
                        if old != new {
                            text.extend([MOVE, " ", &new, "\n"]);
                        }
                    }
                    (None, None) => return patch.into(),
                }
                continue;
            }
            if let Some(ranges) = line.strip_prefix("@@ -") {
                let count = |range: Option<&str>| {
                    range
                        .and_then(|range| range.split_once(','))
                        .map_or(Some(1), |(_, count)| count.parse().ok())
                };
                let mut ranges = ranges.split_whitespace();
                let (Some(old), Some(new)) = (count(ranges.next()), count(ranges.next())) else {
                    return patch.into();
                };
                left = (old, new);
                if !deleting && old > 0 {
                    text.push_str("@@\n");
                }
            }
            continue;
        }
        if line.starts_with('\\') {
            continue;
        }
        if !line.starts_with('+') {
            left.0 = left.0.saturating_sub(1);
        }
        if !line.starts_with('-') {
            left.1 = left.1.saturating_sub(1);
        }
        if !deleting {
            text.extend([if line.is_empty() { " " } else { line }, "\n"]);
        }
    }
    text.push_str(END);
    text.into()
}

#[allow(clippy::too_many_lines)]
fn parse(patch: &str) -> Result<Vec<Operation>, String> {
    let lines: Vec<&str> = patch
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let mut index = lines
        .iter()
        .position(|line| line.trim_start().starts_with(BEGIN))
        .ok_or_else(|| format!("the patch must start with {BEGIN}"))?;
    if !lines[index].trim_start().starts_with(BEGIN) {
        return Err("the patch must start with the begin marker".to_owned());
    }
    index += 1;
    let mut operations = Vec::new();
    while index < lines.len() {
        let line = lines[index].trim_start();
        if line.starts_with(END) {
            index += 1;
            if index < lines.len() && !lines[index].trim().is_empty() {
                return Err("only blank lines may follow the end marker".to_owned());
            }
            return Ok(operations);
        }
        if let Some(path) = header(line, ADD) {
            index += 1;
            let mut content = Vec::new();
            let mut separators = 0;
            while index < lines.len() && !is_header(lines[index].trim_start()) {
                let value = lines[index];
                if let Some(text) = value.strip_prefix('+') {
                    content.push(text.to_owned());
                    separators = 0;
                } else if value.is_empty() {
                    content.push(String::new());
                    separators += 1;
                } else {
                    return Err(format!(
                        "line {} of the added file {path} must start with +",
                        index + 1
                    ));
                }
                index += 1;
            }
            content.truncate(content.len() - separators);
            operations.push(Operation::Add {
                path,
                lines: content,
            });
        } else if let Some(path) = header(line, DELETE) {
            operations.push(Operation::Delete { path });
            index += 1;
        } else if let Some(path) = header(line, UPDATE) {
            index += 1;
            let mut move_to = None;
            let mut hunks = Vec::new();
            let mut current: Option<Hunk> = None;
            while index < lines.len() {
                let inner = lines[index].trim_start();
                if is_header(inner) {
                    break;
                }
                if let Some(destination) = header(inner, MOVE) {
                    if current.is_some() {
                        return Err("a move must come before the first hunk".to_owned());
                    }
                    move_to = Some(destination);
                    index += 1;
                    continue;
                }
                if inner.starts_with("@@") {
                    if let Some(hunk) = current.take() {
                        hunks.push(hunk);
                    }
                    let anchor = inner.strip_prefix("@@").unwrap_or_default().trim_start();
                    current = Some(Hunk {
                        anchor: (!anchor.is_empty()).then(|| anchor.to_owned()),
                        ..Hunk::default()
                    });
                    index += 1;
                    continue;
                }
                if inner.starts_with(EOF) {
                    if let Some(hunk) = current.as_mut() {
                        hunk.at_eof = true;
                    }
                    index += 1;
                    continue;
                }
                let Some(hunk) = current.as_mut() else {
                    if inner.is_empty() {
                        index += 1;
                        continue;
                    }
                    return Err(format!(
                        "line {} must start with @@ before a change",
                        index + 1
                    ));
                };
                let (prefix, text) = split_line(lines[index]);
                hunk.lines.push((prefix, text.to_owned()));
                index += 1;
            }
            if let Some(mut hunk) = current.take() {
                let mut end = index;
                while lines[end - 1].is_empty()
                    && hunk
                        .lines
                        .pop_if(|(prefix, text)| *prefix == ' ' && text.is_empty())
                        .is_some()
                {
                    end -= 1;
                }
                hunks.push(hunk);
            }
            if hunks.is_empty() && move_to.is_none() {
                return Err(format!("the update for {path} has no changes"));
            }
            operations.push(Operation::Update {
                path,
                move_to,
                hunks,
            });
        } else if line.is_empty() {
            index += 1;
        } else {
            return Err(format!(
                "line {} is not a file header: {}",
                index + 1,
                lines[index].trim()
            ));
        }
    }
    Err(format!("the patch is missing {END}"))
}

fn pieces(patch: &str) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    for operation in parse(patch).ok()? {
        match operation {
            Operation::Add { path, lines } => {
                let mut text = format!("{ADD} {path}\n");
                for line in lines {
                    text.extend(["+", &line, "\n"]);
                }
                found.push((String::new(), text));
            }
            Operation::Delete { path } => {
                found.push((String::new(), format!("{DELETE} {path}\n")));
            }
            Operation::Update {
                path,
                move_to: Some(destination),
                hunks,
            } => {
                let hunks: String = hunks.iter().map(Hunk::text).collect();
                let text = format!("{UPDATE} {path}\n{MOVE} {destination}\n{hunks}");
                found.push((String::new(), text));
            }
            Operation::Update { path, hunks, .. } => {
                let title = format!("{UPDATE} {path}\n");
                found.extend(hunks.iter().map(|hunk| (title.clone(), hunk.text())));
            }
        }
    }
    Some(found)
}

pub(crate) fn parts(patch: &str) -> Option<Vec<String>> {
    let pieces = pieces(patch)?;
    Some(
        pieces
            .into_iter()
            .map(|(title, text)| title + &text)
            .collect(),
    )
}

pub(crate) fn without(patch: &str, declined: &[usize]) -> Option<String> {
    let mut text = format!("{BEGIN}\n");
    let mut section = String::new();
    for (index, (title, part)) in pieces(patch)?.into_iter().enumerate() {
        if declined.contains(&index) {
            continue;
        }
        if title != section {
            text.push_str(&title);
            section = title;
        }
        text.push_str(&part);
    }
    text.push_str(END);
    Some(text)
}

fn is_header(line: &str) -> bool {
    line.starts_with(ADD)
        || line.starts_with(DELETE)
        || line.starts_with(UPDATE)
        || line.starts_with(END)
}

fn header(line: &str, marker: &str) -> Option<String> {
    let path = line.strip_prefix(marker)?.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

fn split_line(line: &str) -> (char, &str) {
    let mut characters = line.chars();
    match characters.next() {
        Some(prefix @ (' ' | '+' | '-')) => (prefix, characters.as_str()),
        _ => (' ', line),
    }
}

fn join(lines: &[String]) -> String {
    lines.join("\n")
}

#[derive(Clone)]
struct Line {
    text: String,
    ending: Option<&'static str>,
}

fn split_lines(content: &str) -> Vec<Line> {
    content
        .split_inclusive('\n')
        .map(|raw| {
            if let Some(text) = raw.strip_suffix("\r\n") {
                Line {
                    text: text.to_owned(),
                    ending: Some("\r\n"),
                }
            } else if let Some(text) = raw.strip_suffix('\n') {
                Line {
                    text: text.to_owned(),
                    ending: Some("\n"),
                }
            } else {
                Line {
                    text: raw.to_owned(),
                    ending: None,
                }
            }
        })
        .chain(
            (content.is_empty() || content.ends_with('\n')).then(|| Line {
                text: String::new(),
                ending: None,
            }),
        )
        .collect()
}

fn join_lines(lines: &[Line], usual: &str) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        out.push_str(&line.text);
        if index + 1 < lines.len() {
            out.push_str(line.ending.unwrap_or(usual));
        }
    }
    out
}

fn matches_exactly(content: &str, hunks: &[Hunk]) -> bool {
    let lines: Vec<&str> = content.lines().collect();
    !hunks.is_empty()
        && hunks.iter().all(|hunk| {
            let old: Vec<&str> = hunk
                .lines
                .iter()
                .filter(|(prefix, _)| *prefix != '+')
                .map(|(_, text)| text.as_str())
                .collect();
            !old.is_empty()
                && lines
                    .windows(old.len())
                    .filter(|window| *window == old.as_slice())
                    .count()
                    == 1
        })
}

fn apply_hunks(content: &mut String, hunks: &[Hunk]) -> Result<(), String> {
    let mut lines = split_lines(content);
    let windows = lines
        .iter()
        .filter(|line| line.ending == Some("\r\n"))
        .count();
    let usual = if windows * 2 >= lines.len() && windows > 0 {
        "\r\n"
    } else {
        "\n"
    };
    let mut cursor = 0;
    for hunk in hunks {
        let old: Vec<&str> = hunk
            .lines
            .iter()
            .filter(|(prefix, _)| *prefix == ' ' || *prefix == '-')
            .map(|(_, text)| text.as_str())
            .collect();
        if hunk.lines.is_empty() {
            return Err("a hunk has no lines".to_owned());
        }
        let mut start = cursor;
        if let Some(anchor) = &hunk.anchor {
            start = find(&lines, cursor, &[anchor.as_str()], false)
                .ok_or_else(|| format!("anchor {anchor:?} was not found"))?;
            if old.is_empty() {
                start += 1;
            }
        }
        if old.is_empty() && (hunk.at_eof || hunk.anchor.is_none()) {
            start =
                lines.len() - usize::from(lines.last().is_some_and(|line| line.text.is_empty()));
        }
        let found = find(&lines, start, &old, hunk.at_eof).or_else(|| only_place(&lines, &old));
        let Some(position) = found else {
            let text: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
            let place = hunk
                .anchor
                .as_ref()
                .map_or_else(String::new, |anchor| format!(" below {anchor:?}"));
            return Err(crate::loose_match::explain(
                &text.join("\n"),
                &old.join("\n"),
                "",
                &format!("the file{place}"),
            )
            .replacen("old_string was", "these patch lines were", 1));
        };
        let end = position + old.len();
        let matched = lines[position..end].to_vec();
        let mut kept = matched.into_iter();
        let mut new = Vec::new();
        for (prefix, text) in &hunk.lines {
            match prefix {
                '+' => new.push(Line {
                    text: text.clone(),
                    ending: None,
                }),
                '-' => {
                    kept.next();
                }
                _ => new.extend(kept.next()),
            }
        }
        cursor = position + new.len();
        lines.splice(position..end, new);
    }
    *content = join_lines(&lines, usual);
    Ok(())
}

fn only_place(lines: &[Line], wanted: &[&str]) -> Option<usize> {
    let mut places = lines
        .windows(wanted.len())
        .enumerate()
        .filter(|(_, window)| {
            window
                .iter()
                .zip(wanted)
                .all(|(line, want)| line.text == *want)
        })
        .map(|(start, _)| start);
    places.next().filter(|_| places.next().is_none())
}

fn find(lines: &[Line], from: usize, wanted: &[&str], at_eof: bool) -> Option<usize> {
    if wanted.is_empty() {
        return Some(from);
    }
    if at_eof {
        let end = lines.len() - usize::from(lines.last().is_some_and(|line| line.text.is_empty()));
        if let Some(start) = end.checked_sub(wanted.len())
            && start >= from
            && lines[start..end]
                .iter()
                .zip(wanted)
                .all(|(line, want)| line.text.trim() == want.trim())
        {
            return Some(start);
        }
    }
    let relaxed = |line: &str| line.trim().to_owned();
    for start in from..lines.len() {
        if start + wanted.len() > lines.len() {
            break;
        }
        let exact = wanted
            .iter()
            .zip(&lines[start..start + wanted.len()])
            .all(|(want, line)| *want == line.text);
        if exact {
            return Some(start);
        }
    }
    for start in from..lines.len() {
        if start + wanted.len() > lines.len() {
            break;
        }
        let relaxed_match = wanted
            .iter()
            .zip(&lines[start..start + wanted.len()])
            .all(|(want, line)| relaxed(want) == relaxed(&line.text));
        if relaxed_match {
            return Some(start);
        }
    }
    None
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::InvalidRequest, message.into())
}

#[cfg(test)]
mod tests {
    use super::{Hunk, apply_hunks, parse};

    fn update(patch: &str) -> Vec<super::Operation> {
        parse(patch).unwrap()
    }

    #[allow(clippy::needless_pass_by_value)]
    fn applied(original: &str, hunks: Vec<Hunk>) -> String {
        let mut content = original.to_owned();
        apply_hunks(&mut content, &hunks).unwrap();
        content
    }

    fn hunks(result: Vec<super::Operation>) -> Vec<Hunk> {
        result
            .into_iter()
            .find_map(|operation| match operation {
                super::Operation::Update { hunks, .. } => Some(hunks),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn a_patch_can_add_update_move_and_delete() {
        let operations = update(
            "\
*** Begin Patch
*** Add File: notes.txt
+one
+two
*** Update File: app.py
*** Move to: main.py
@@ def greet():
-print(\"Hi\")
+print(\"Hello\")
*** Delete File: old.txt
*** End Patch
",
        );
        assert_eq!(operations.len(), 3);
    }

    #[test]
    fn a_hunk_replaces_the_matching_lines_only() {
        let original = "a\nb\nc\nd\n";
        let result = applied(
            original,
            hunks(update(
                "\
*** Begin Patch
*** Update File: f.txt
@@ b
-b
+B
@@ d
-d
+D
*** End Patch
",
            )),
        );
        assert_eq!(result, "a\nB\nc\nD\n");
    }

    #[test]
    fn trailing_whitespace_differences_still_match() {
        let original = "alpha  \nbeta\n";
        let result = applied(
            original,
            hunks(update(
                "\
*** Begin Patch
*** Update File: f.txt
@@
-alpha
+ALPHA
*** End Patch
",
            )),
        );
        assert_eq!(result, "ALPHA\nbeta\n");
    }

    #[test]
    fn crlf_line_endings_are_preserved() {
        let result = applied(
            "a\r\nb\r\nc\r\n",
            hunks(update(
                "*** Begin Patch\n*** Update File: f.txt\n@@\n-b\n+B\n*** End Patch\n",
            )),
        );
        assert_eq!(result, "a\r\nB\r\nc\r\n");
    }

    #[test]
    fn a_change_at_the_end_is_checked() {
        let mut content = "only\n".to_owned();
        let hunk = Hunk {
            anchor: None,
            lines: vec![(' ', "extra".to_owned()), ('+', "next".to_owned())],
            at_eof: false,
        };
        assert!(apply_hunks(&mut content, &[hunk]).is_err());
    }

    #[test]
    fn a_failed_install_restores_replacements_deletions_and_additions() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("existing");
        let deleted = dir.path().join("deleted");
        let new = dir.path().join("added");
        let missing = dir.path().join("missing");
        std::fs::write(&first, "original").unwrap();
        std::fs::write(&deleted, "saved").unwrap();
        let stage =
            |path: &std::path::Path, text: &str| Some(crate::write::stage(path, text).unwrap());
        let result = super::install_all(vec![
            (&first, stage(&first, "changed"), stage(&first, "original")),
            (&deleted, None, stage(&deleted, "saved")),
            (&new, stage(&new, "new"), None),
            (&missing, None, None),
        ]);
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(first).unwrap(), "original");
        assert_eq!(std::fs::read_to_string(deleted).unwrap(), "saved");
        assert!(!new.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn multiple_hunks_only_match_remaining_original_lines() {
        for (original, body, expected) in [
            ("x\ny\nx\n", "@@\n-x\n+z\n*** End of File", "x\ny\nz\n"),
            ("x\nx\n", "@@\n-x\n+x\n+y\n@@\n-x\n+z", "x\ny\nz\n"),
            ("a\nb\n", "@@\n+first\n@@\n+second", "a\nb\nfirst\nsecond\n"),
        ] {
            let patch = format!("*** Begin Patch\n*** Update File: f.txt\n{body}\n*** End Patch");
            assert_eq!(applied(original, hunks(update(&patch))), expected);
        }
        let mut text = "a\nx\n".to_owned();
        let changes = hunks(update(
            "*** Begin Patch\n*** Update File: f.txt\n@@ absent\n-x\n+z\n*** End Patch",
        ));
        assert!(apply_hunks(&mut text, &changes).is_err());
        assert_eq!(text, "a\nx\n");
    }

    #[test]
    fn a_missing_marker_is_refused() {
        assert!(parse("*** Update File: a\n@@\n-x\n+y\n*** End Patch\n").is_err());
        assert!(parse("*** Begin Patch\n*** Update File: a\n@@\n-x\n+y\n").is_err());
    }

    #[test]
    fn a_blank_line_between_sections_is_not_part_of_the_change() {
        let operations = update(
            "*** Begin Patch\n*** Add File: new.txt\n+one\n+\n\n*** Update File: f.txt\n@@\n-b\n+B\n\n*** Delete File: old.txt\n*** End Patch\n",
        );
        let super::Operation::Add { lines, .. } = &operations[0] else {
            panic!("the first section adds a file");
        };
        assert_eq!(lines, &["one", ""]);
        assert_eq!(applied("a\nb\nc\n", hunks(operations)), "a\nB\nc\n");
    }

    #[test]
    fn untouched_lines_keep_their_own_endings() {
        let patch = "*** Begin Patch\n*** Update File: f.txt\n@@\n a\n-b\n+B\n*** End Patch\n";
        assert_eq!(
            applied("a\r\nb\r\nc\nd\r\n", hunks(update(patch))),
            "a\r\nB\r\nc\nd\r\n"
        );
    }

    #[test]
    fn hunks_in_the_wrong_order_apply_and_a_miss_shows_the_closest_lines() {
        let patch = |body: &str| {
            hunks(update(&format!(
                "*** Begin Patch\n*** Update File: f.txt\n{body}*** End Patch\n"
            )))
        };
        let result = applied("a\nb\nc\nd\n", patch("@@\n-d\n+D\n@@\n-a\n+A\n"));
        assert_eq!(result, "A\nb\nc\nD\n");
        let mut content = "first line here\nsecond line here\n".to_owned();
        let error = apply_hunks(&mut content, &patch("@@\n-second line hare\n+x\n")).unwrap_err();
        assert!(error.contains("2\tsecond line here"), "{error}");
        assert!(
            error.starts_with("these patch lines were not found"),
            "{error}"
        );
    }

    #[test]
    fn a_unified_diff_is_understood() {
        let diff = "diff --git a/f.txt b/g.txt\nindex 1..2 100644\n--- a/f.txt\t2026\n+++ b/g.txt\n@@ -1,3 +1,3 @@ fn x\n a\n--- b\n+++ B\n c\n\\ No newline at end of file\n--- /dev/null\n+++ b/new file.txt\n@@ -0,0 +1 @@\n+one\n--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";
        let text = super::from_unified(diff);
        let operations = update(&text);
        assert!(
            matches!(&operations[1], super::Operation::Add { path, lines } if path == "new file.txt" && lines == &["one"])
        );
        assert!(matches!(&operations[2], super::Operation::Delete { path } if path == "old.txt"));
        assert!(
            matches!(&operations[0], super::Operation::Update { path, move_to: Some(to), .. } if path == "f.txt" && to == "g.txt")
        );
        assert_eq!(applied("a\n-- b\nc\n", hunks(operations)), "a\n++ B\nc\n");
        assert_eq!(super::from_unified("nothing"), "nothing");
    }

    #[test]
    fn an_insertion_without_an_anchor_goes_to_the_end() {
        let patch = "*** Begin Patch\n*** Update File: f.txt\n@@\n+last\n*** End Patch\n";
        assert_eq!(applied("a\nb\n", hunks(update(patch))), "a\nb\nlast\n");
        assert_eq!(applied("a\nb", hunks(update(patch))), "a\nb\nlast");
    }

    #[test]
    fn a_wrong_end_of_file_mark_still_finds_the_lines() {
        let patch =
            "*** Begin Patch\n*** Update File: f.txt\n@@\n-a\n+A\n*** End of File\n*** End Patch\n";
        assert_eq!(applied("a\nb\nc\n", hunks(update(patch))), "A\nb\nc\n");
    }
}
