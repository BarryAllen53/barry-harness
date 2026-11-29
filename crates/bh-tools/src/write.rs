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
        if !was_read(context.session, &path, &existing) {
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
    note_read(context.session, &path, &text);
    Ok(format!("wrote {} bytes to {name}", text.len()))
}

pub fn edit(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let old = string_arg(args, "old_string")?;
    let new = string_arg(args, "new_string")?;
    let replace_all = flag_arg(args, "replace_all");
    let name = relative(context.root, &path);
    if old.is_empty() {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "old_string must not be empty",
        ));
    }
    let original = std::fs::read_to_string(&path).map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    if !was_read(context.session, &path, &original) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!("{name} changed since it was read; read it again before editing"),
        ));
    }
    let count = original.matches(&old).count();
    if count == 0 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("old_string was not found in {name}"),
        ));
    }
    if count > 1 && !replace_all {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("old_string appears {count} times in {name}; add context or set replace_all"),
        ));
    }
    let edited = if replace_all {
        original.replace(&old, &new)
    } else {
        original.replacen(&old, &new, 1)
    };
    crate::syntax::check(&path, &edited)?;
    std::fs::write(&path, &edited).map_err(|error| {
        ToolError::new(
            ErrorCode::ToolFailed,
            format!("{name} cannot be written: {error}"),
        )
    })?;
    note_read(context.session, &path, &edited);
    Ok(format!("edited {name}, {count} replacement(s)"))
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
