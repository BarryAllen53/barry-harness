use std::path::Path;

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{
    ToolContext, flag_arg,
    guard::{ToolError, resolve},
    note_read, relative, string_arg, was_read,
};

pub fn write(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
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
    if let Ok(existing) = std::fs::read(&path) {
        let existing = String::from_utf8(existing).map_err(|_| {
            ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("{name} is not UTF-8 text"),
            )
        })?;
        if !was_read(context.scope, &path, &existing) {
            return Err(ToolError::new(
                ErrorCode::PolicyDenied,
                format!("{name} changed since it was read; read it again before writing"),
            ));
        }
    }
    ensure_parent(&path)?;
    crate::syntax::check(&path, &text)?;
    std::fs::write(&path, &text).map_err(|error| {
        ToolError::new(
            ErrorCode::ToolFailed,
            format!("{name} cannot be written: {error}"),
        )
    })?;
    note_read(context.scope, &path, &text);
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
        Ok(Self {
            old,
            new: string_arg(args, "new_string")?,
            replace_all: flag_arg(args, "replace_all"),
        })
    }

    fn apply(&self, text: &str, name: &str) -> Result<(String, usize), ToolError> {
        let old = match_line_endings(text, &self.old);
        let new = match_line_endings(text, &self.new);
        let count = text.matches(&old).count();
        if count == 0 {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("old_string was not found in {name}"),
            ));
        }
        if count > 1 && !self.replace_all {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!(
                    "old_string appears {count} times in {name}; add context or set replace_all"
                ),
            ));
        }
        let edited = if self.replace_all {
            text.replace(&old, &new)
        } else {
            text.replacen(&old, &new, 1)
        };
        Ok((edited, count))
    }
}

fn match_line_endings(text: &str, value: &str) -> String {
    if text.contains("\r\n") {
        value.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        value.replace("\r\n", "\n")
    }
}

pub(crate) fn parse_replacements(args: &Value) -> Result<Vec<Replacement>, ToolError> {
    let items = args
        .get("edits")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::new(ErrorCode::ToolInvalidInput, "edits must be an array"))?;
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
            Replacement::from_args(item).map_err(|error| numbered(index, items.len(), &error))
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

fn read_for_edit(context: &ToolContext<'_>, path: &Path, name: &str) -> Result<String, ToolError> {
    let original = std::fs::read_to_string(path).map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    if !was_read(context.scope, path, &original) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!("{name} changed since it was read; read it again before editing"),
        ));
    }
    Ok(original)
}

fn store_edit(
    context: &ToolContext<'_>,
    path: &Path,
    name: &str,
    edited: &str,
) -> Result<(), ToolError> {
    crate::syntax::check(path, edited)?;
    std::fs::write(path, edited).map_err(|error| {
        ToolError::new(
            ErrorCode::ToolFailed,
            format!("{name} cannot be written: {error}"),
        )
    })?;
    note_read(context.scope, path, edited);
    crate::cache::invalidate(path);
    Ok(())
}

pub fn edit(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let lock = crate::file_lock(&path);
    let _lock = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let replacement = Replacement::from_args(args)?;
    let name = relative(context.root, &path);
    let original = read_for_edit(context, &path, &name)?;
    let (edited, count) = replacement.apply(&original, &name)?;
    store_edit(context, &path, &name, &edited)?;
    Ok(format!("edited {name}, {count} replacement(s)"))
}

pub fn multi_edit(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let lock = crate::file_lock(&path);
    let _lock = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let replacements = parse_replacements(args)?;
    let name = relative(context.root, &path);
    let original = read_for_edit(context, &path, &name)?;
    let (edited, count) = apply_replacements(&original, &replacements, &name)?;
    store_edit(context, &path, &name, &edited)?;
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
