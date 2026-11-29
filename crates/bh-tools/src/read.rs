use std::fmt::Write as _;

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    note_read, number_arg, relative, string_arg,
};

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_LINES: u64 = 2000;

pub fn read(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let name = relative(context.root, &path);
    let metadata = std::fs::metadata(&path).map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is not a file"),
        ));
    }
    if metadata.len() > MAX_BYTES {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is larger than 10 MB"),
        ));
    }
    let bytes = std::fs::read(&path).map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("{name} is not UTF-8 text"),
        )
    })?;
    note_read(context.session, &path, &text);
    let offset = number_arg(args, "offset")?.unwrap_or(1).max(1);
    let limit = number_arg(args, "limit")?
        .unwrap_or(DEFAULT_LINES)
        .clamp(1, DEFAULT_LINES);
    let mut out = String::new();
    let mut shown = 0_u64;
    for (index, line) in text.lines().enumerate() {
        let number = u64::try_from(index).unwrap_or(u64::MAX) + 1;
        if number < offset {
            continue;
        }
        if shown >= limit {
            break;
        }
        writeln!(out, "{number:>6}\t{line}").expect("a string write cannot fail");
        shown += 1;
    }
    if shown == 0 {
        return Ok(format!("{name} has no lines at offset {offset}"));
    }
    Ok(out)
}
