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

#[allow(clippy::too_many_lines)]
pub fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let patch = string_arg(args, "patch")?;
    let operations = parse(&patch).map_err(invalid)?;
    if operations.is_empty() {
        return Err(invalid("the patch has no file sections"));
    }
    let mut overlay: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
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
                let Some(mut body) = staged_checked(context, &overlay, &target, &path, "patching")?
                else {
                    return Err(invalid(format!("{path} does not exist")));
                };
                apply_hunks(&mut body, &hunks)
                    .map_err(|message| invalid(format!("{path}: {message}")))?;
                let destination = if let Some(destination) = move_to {
                    let next = resolve(context.root, &destination)?;
                    if staged(&overlay, &next)?.is_some() {
                        return Err(invalid(format!("{destination} already exists")));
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
    for (path, body) in &overlay {
        match body {
            Some(body) => {
                if let Some(parent) = path.parent()
                    && !parent.exists()
                {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        ToolError::new(
                            bh_types::ErrorCode::ToolFailed,
                            format!("{} could not be created: {error}", parent.display()),
                        )
                    })?;
                }
                let temporary = path.with_extension(format!("bh-{}.tmp", std::process::id()));
                std::fs::write(&temporary, body).map_err(|error| {
                    ToolError::new(
                        bh_types::ErrorCode::ToolFailed,
                        format!("{} could not be written: {error}", path.display()),
                    )
                })?;
                std::fs::rename(&temporary, path).map_err(|error| {
                    ToolError::new(
                        bh_types::ErrorCode::ToolFailed,
                        format!("{} could not be replaced: {error}", path.display()),
                    )
                })?;
                crate::note_write(context.scope, path, body);
                crate::cache::invalidate(path);
            }
            None => {
                if path.exists() {
                    std::fs::remove_file(path).map_err(|error| {
                        ToolError::new(
                            bh_types::ErrorCode::ToolFailed,
                            format!("{} could not be deleted: {error}", path.display()),
                        )
                    })?;
                }
            }
        }
    }
    Ok(format!("{}.", touched.join("; ")))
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
            while index < lines.len() && !is_header(lines[index].trim_start()) {
                let value = lines[index];
                if let Some(text) = value.strip_prefix('+') {
                    content.push(text.to_owned());
                } else if value.is_empty() {
                    content.push(String::new());
                } else {
                    return Err(format!(
                        "line {} of the added file {path} must start with +",
                        index + 1
                    ));
                }
                index += 1;
            }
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
            if let Some(hunk) = current.take() {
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

fn apply_hunks(content: &mut String, hunks: &[Hunk]) -> Result<(), String> {
    let separator = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = content
        .split('\n')
        .map(|line| line.trim_end_matches('\r').to_owned())
        .collect();
    let mut cursor = 0;
    for hunk in hunks {
        let old: Vec<&str> = hunk
            .lines
            .iter()
            .filter(|(prefix, _)| *prefix == ' ' || *prefix == '-')
            .map(|(_, text)| text.as_str())
            .collect();
        let new: Vec<String> = hunk
            .lines
            .iter()
            .filter(|(prefix, _)| *prefix == ' ' || *prefix == '+')
            .map(|(_, text)| text.clone())
            .collect();
        if old.is_empty() && new.is_empty() {
            return Err("a hunk has no lines".to_owned());
        }
        let mut start = cursor;
        if let Some(anchor) = &hunk.anchor
            && let Some(found) = find(&lines, 0, &[anchor.as_str()], false)
        {
            start = start.max(found);
        }
        let Some(position) = find(&lines, start, &old, false) else {
            return Err(format!(
                "the lines below the anchor {:?} were not found; read the file again and retry",
                hunk.anchor.as_deref().unwrap_or("")
            ));
        };
        let end = position + old.len();
        if hunk.at_eof {
            let last = if lines.last().is_some_and(String::is_empty) {
                lines.len() - 1
            } else {
                lines.len()
            };
            if end != last {
                return Err("the change must be at the end of the file".to_owned());
            }
        }
        lines.splice(position..end, new);
        cursor = position;
    }
    *content = lines.join(separator);
    Ok(())
}

fn find(lines: &[String], from: usize, wanted: &[&str], _at_eof: bool) -> Option<usize> {
    if wanted.is_empty() {
        return Some(from);
    }
    let relaxed = |line: &str| line.trim().to_owned();
    for start in from..lines.len() {
        if start + wanted.len() > lines.len() {
            break;
        }
        let exact = wanted
            .iter()
            .zip(&lines[start..start + wanted.len()])
            .all(|(want, line)| *want == line);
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
            .all(|(want, line)| relaxed(want) == relaxed(line));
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
    fn a_missing_marker_is_refused() {
        assert!(parse("*** Update File: a\n@@\n-x\n+y\n*** End Patch\n").is_err());
        assert!(parse("*** Begin Patch\n*** Update File: a\n@@\n-x\n+y\n").is_err());
    }
}
