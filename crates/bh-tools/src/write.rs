use std::path::Path;

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{
    ToolContext, flag_arg,
    guard::{ToolError, resolve},
    note_write, read_record, reject_unknown_args, relative, string_arg, was_read,
};

pub fn write(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    reject_unknown_args(args, &["path", "content"], "write_file")?;
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let lock = crate::file_lock(&path);
    let _lock = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = string_arg(args, "content")?;
    let name = relative(context.root, &path);
    if path.is_dir() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is a directory"),
        ));
    }
    match std::fs::read_to_string(&path) {
        Ok(existing) if !was_read(context.scope, &path, &existing) => {
            return Err(changed_error(
                context,
                &path,
                &name,
                existing.len(),
                "writing",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(&path, &error)),
    }
    crate::syntax::check(&path, &text)?;
    ensure_parent(&path)?;
    atomic_write(&path, &text)?;
    note_write(context.scope, &path, &text);
    crate::cache::invalidate(&path);
    Ok(format!("wrote {} bytes to {name}", text.len()))
}

const MAX_EDITS: usize = 100;

pub(crate) struct Replacement {
    old: String,
    new: String,
    replace_all: bool,
}

impl Replacement {
    fn from_args(args: &Value) -> Result<Self, ToolError> {
        let old = string_arg(args, "old_string")?;
        if old.is_empty() {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                "old_string must not be empty",
            ));
        }
        let new = string_arg(args, "new_string")?;
        if old == new {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                "old_string and new_string are the same, so there is nothing to change",
            ));
        }
        Ok(Self {
            old,
            new,
            replace_all: flag_arg(args, "replace_all"),
        })
    }

    fn is_exact(&self, text: &str) -> bool {
        text.replace("\r\n", "\n")
            .matches(&self.old.replace("\r\n", "\n"))
            .count()
            == 1
    }

    fn apply(&self, text: &str, name: &str) -> Result<(String, usize), ToolError> {
        let normalized = text.replace("\r\n", "\n");
        let old = self.old.replace("\r\n", "\n");
        let count = normalized.matches(&old).count();
        if count == 0 {
            return self.apply_loosely(text, &normalized, &old, name);
        }
        if count > 1 && !self.replace_all {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!(
                    "old_string appears {count} times in {name}; add context or set replace_all"
                ),
            ));
        }
        let mut edited = String::with_capacity(text.len());
        let default_new = match_line_endings(text, &self.new);
        let mut source = text;
        let mut previous = 0;
        for (start, _) in normalized.match_indices(&old) {
            let prefix = original_len(source, start - previous);
            edited.push_str(&source[..prefix]);
            source = &source[prefix..];
            let used = original_len(source, old.len());
            let matched = &source[..used];
            if matched.contains('\n') {
                edited.push_str(&match_line_endings(matched, &self.new));
            } else {
                edited.push_str(&default_new);
            }
            source = &source[used..];
            previous = start + old.len();
        }
        edited.push_str(source);
        Ok((edited, count))
    }

    fn apply_loosely(
        &self,
        text: &str,
        normalized: &str,
        old: &str,
        name: &str,
    ) -> Result<(String, usize), ToolError> {
        let new = self.new.replace("\r\n", "\n");
        let Some(found) = crate::loose_match::find(normalized, old, &new) else {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                crate::loose_match::explain(normalized, old, &new, name),
            ));
        };
        let start = original_len(text, found.span.start);
        let end = start + original_len(&text[start..], found.span.len());
        let replaced = &text[start..end];
        let endings = if replaced.contains('\n') {
            replaced
        } else {
            text
        };
        let new = match_line_endings(endings, &found.new);
        Ok((format!("{}{new}{}", &text[..start], &text[end..]), 1))
    }
}

fn original_len(text: &str, normalized_len: usize) -> usize {
    let mut consumed = 0;
    for _ in 0..normalized_len {
        consumed += if text.as_bytes()[consumed..].starts_with(b"\r\n") {
            2
        } else {
            1
        };
    }
    consumed
}

pub(crate) fn match_line_endings(text: &str, value: &str) -> String {
    if text.contains("\r\n") {
        value.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        value.replace("\r\n", "\n")
    }
}

pub(crate) fn parse_replacements(args: &Value) -> Result<Vec<Replacement>, ToolError> {
    let Some(items) = args.get("edits") else {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "multi_edit needs an edits array",
        ));
    };
    let Some(items) = items.as_array() else {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "edits must be an array of edit objects",
        ));
    };
    if items.is_empty() || items.len() > MAX_EDITS {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("edits must hold between 1 and {MAX_EDITS} items"),
        ));
    }
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let item = item.as_object().ok_or_else(|| {
                ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    format!("edit {} must be a JSON object", index + 1),
                )
            })?;
            reject_unknown_args(
                &Value::Object(item.clone()),
                &["old_string", "new_string", "replace_all"],
                &format!("edit {}", index + 1),
            )?;
            Replacement::from_args(&Value::Object(item.clone()))
                .map_err(|error| numbered(index, items.len(), &error))
        })
        .collect()
}

pub(crate) fn apply_replacements(
    original: &str,
    replacements: &[Replacement],
    name: &str,
) -> Result<(String, usize), ToolError> {
    let mut text = original.to_owned();
    let mut total = 0;
    for (index, replacement) in replacements.iter().enumerate() {
        let (edited, count) = replacement
            .apply(&text, name)
            .map_err(|error| numbered(index, replacements.len(), &error))?;
        text = edited;
        total += count;
    }
    Ok((text, total))
}

fn apply_to_file(
    context: &ToolContext<'_>,
    path: &Path,
    name: &str,
    replacements: &[Replacement],
    args: &Value,
) -> Result<(String, usize, bool), ToolError> {
    let original = read_text(context, path, name)?;
    let known = was_read(context.scope, path, &original);
    if !known {
        crate::ignore_file::refuse(context.root, path)?;
    }
    let mut text = original.clone();
    let mut total = 0;
    for (index, replacement) in replacements.iter().enumerate() {
        if !known && !replacement.is_exact(&text) {
            return Err(changed_error(
                context,
                path,
                name,
                original.len(),
                "editing text that does not match exactly one place",
            ));
        }
        let (edited, count) = replacement.apply(&text, name).map_err(|error| {
            if replacements.len() == 1 && args.get("edits").is_none() {
                error
            } else {
                numbered(index, replacements.len(), &error)
            }
        })?;
        text = edited;
        total += count;
    }
    verify_hash(args, &original)?;
    Ok((text, total, known))
}

fn numbered(index: usize, total: usize, error: &ToolError) -> ToolError {
    ToolError::new(
        error.code,
        format!(
            "edit {} of {total}: {}; nothing was written",
            index + 1,
            error.message
        ),
    )
}

fn read_text(context: &ToolContext<'_>, path: &Path, name: &str) -> Result<String, ToolError> {
    std::fs::read_to_string(path).map_err(|error| {
        let hint = if error.kind() == std::io::ErrorKind::NotFound {
            crate::suggest::missing_file(Some(context.root), path)
        } else {
            String::new()
        };
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}{hint}"),
        )
    })
}

pub(crate) fn read_for_edit(
    context: &ToolContext<'_>,
    path: &Path,
    name: &str,
) -> Result<String, ToolError> {
    let original = read_text(context, path, name)?;
    if !was_read(context.scope, path, &original) {
        return Err(changed_error(
            context,
            path,
            name,
            original.len(),
            "editing",
        ));
    }
    Ok(original)
}

pub(crate) fn changed_error(
    context: &ToolContext<'_>,
    path: &Path,
    name: &str,
    bytes: usize,
    action: &str,
) -> ToolError {
    let message = match read_record(context.scope, path) {
        Some(record) if record.written => format!(
            "{name} changed since you wrote it; read it again before {action} (was {} bytes when you wrote it, now {bytes} bytes)",
            record.bytes
        ),
        Some(record) => format!(
            "{name} changed since you read it; read it again before {action} (was {} bytes when you read it, now {bytes} bytes)",
            record.bytes
        ),
        None => format!(
            "{name} has not been read in this conversation; grep does not count as reading it, call read_file before {action}"
        ),
    };
    ToolError::new(ErrorCode::PolicyDenied, message)
}

pub(crate) fn io_error(path: &Path, error: &std::io::Error) -> ToolError {
    ToolError::new(
        ErrorCode::ToolFailed,
        format!("{}: {error}", path.display()),
    )
}

pub(crate) fn stage(path: &Path, text: &str) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write as _;
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(text.as_bytes())?;
    match std::fs::metadata(path) {
        Ok(meta) => {
            if meta.permissions().readonly() || !meta.is_file() {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            file.as_file().set_permissions(meta.permissions())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    file.as_file().sync_all()?;
    Ok(file)
}

pub(crate) fn atomic_write(path: &Path, text: &str) -> Result<(), ToolError> {
    stage(path, text)
        .and_then(|file| file.persist(path).map_err(|e| e.error))
        .map_err(|e| io_error(path, &e))?;
    Ok(())
}

pub(crate) fn store_edit(
    context: &ToolContext<'_>,
    path: &Path,
    edited: &str,
    known: bool,
) -> Result<(), ToolError> {
    crate::syntax::check(path, edited)?;
    atomic_write(path, edited)?;
    if known {
        note_write(context.scope, path, edited);
    }
    crate::cache::invalidate(path);
    Ok(())
}

pub fn edit(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    reject_unknown_args(
        args,
        &[
            "path",
            "old_string",
            "new_string",
            "replace_all",
            "expected_sha256",
            "dry_run",
        ],
        "edit_file",
    )?;
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let lock = crate::file_lock(&path);
    let _lock = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let replacement = Replacement::from_args(args)?;
    let name = relative(context.root, &path);
    let (edited, count, known) = apply_to_file(context, &path, &name, &[replacement], args)?;
    if dry_run(args)? {
        crate::syntax::check(&path, &edited)?;
        return Ok(format!(
            "Validated {count} replacement(s) in {name}. No files changed."
        ));
    }
    store_edit(context, &path, &edited, known)?;
    Ok(format!("edited {name}, {count} replacement(s)"))
}

pub fn multi_edit(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    reject_unknown_args(
        args,
        &["path", "edits", "expected_sha256", "dry_run"],
        "multi_edit",
    )?;
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let lock = crate::file_lock(&path);
    let _lock = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let replacements = parse_replacements(args)?;
    let name = relative(context.root, &path);
    let (edited, count, known) = apply_to_file(context, &path, &name, &replacements, args)?;
    if dry_run(args)? {
        crate::syntax::check(&path, &edited)?;
        return Ok(format!(
            "Validated {count} replacement(s) in {name}. No files changed."
        ));
    }
    store_edit(context, &path, &edited, known)?;
    Ok(format!(
        "edited {name}, {} edit(s), {count} replacement(s)",
        replacements.len()
    ))
}

fn ensure_parent(path: &Path) -> Result<(), ToolError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    std::fs::create_dir_all(parent).map_err(|error| {
        ToolError::new(
            ErrorCode::ToolFailed,
            format!("the folder cannot be created: {error}"),
        )
    })
}

pub(crate) fn dry_run(args: &Value) -> Result<bool, ToolError> {
    match args.get("dry_run") {
        None => Ok(false),
        Some(value) => crate::lenient_bool(value).ok_or_else(|| {
            ToolError::new(ErrorCode::ToolInvalidInput, "dry_run must be a boolean")
        }),
    }
}
fn verify_hash(args: &Value, original: &str) -> Result<(), ToolError> {
    if let Some(hash) = crate::optional_string(args, "expected_sha256")?
        && !hash.eq_ignore_ascii_case(&crate::hex(crate::content_digest(original)))
    {
        return Err(ToolError::new(
            ErrorCode::ToolFailed,
            "SHA-256 mismatch; read the file again",
        ));
    }
    Ok(())
}
