use std::fmt::Write as _;

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    note_read, number_arg, relative, string_arg,
};

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_LINES: u64 = 400;
const MAX_LINES: u64 = 2000;
const MAX_RESULT_BYTES: usize = 64 * 1024;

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
    let offset = number_arg(args, "offset")?.unwrap_or(1).max(1);
    let char_offset = number_arg(args, "char_offset")?.unwrap_or(0);
    let limit = number_arg(args, "limit")?
        .unwrap_or(if char_offset > 0 { 1 } else { DEFAULT_LINES })
        .clamp(1, MAX_LINES);
    if char_offset > 0 && limit != 1 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "char_offset requires limit 1",
        ));
    }
    let mut out = String::new();
    let mut shown = 0_u64;
    for (index, line) in text.lines().enumerate() {
        let number = u64::try_from(index).unwrap_or(u64::MAX) + 1;
        if number < offset {
            continue;
        }
        if shown >= limit || (shown > 0 && out.len().saturating_add(line.len()) > MAX_RESULT_BYTES)
        {
            writeln!(
                out,
                "[More lines available; continue with offset {number}.]"
            )
            .expect("a string write cannot fail");
            break;
        }
        if line.len() > MAX_RESULT_BYTES || char_offset > 0 {
            append_long_line(
                &mut out,
                line,
                number,
                char_offset,
                text.lines().nth(index + 1).is_some(),
            )?;
            shown += 1;
            break;
        }
        writeln!(out, "{number:>6}\t{line}").expect("a string write cannot fail");
        shown += 1;
    }
    if shown == 0 {
        note_read(context.session, &path, &text);
        return Ok(format!("{name} has no lines at offset {offset}"));
    }
    note_read(context.session, &path, &text);
    Ok(out)
}

fn append_long_line(
    out: &mut String,
    line: &str,
    number: u64,
    char_offset: u64,
    more_lines: bool,
) -> Result<(), ToolError> {
    let start = if char_offset == 0 {
        0
    } else {
        line.char_indices()
            .nth(usize::try_from(char_offset).unwrap_or(usize::MAX))
            .map_or(line.len(), |(index, _)| index)
    };
    if start == line.len() && char_offset > 0 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("line {number} has no character at offset {char_offset}"),
        ));
    }
    let mut end = start.saturating_add(MAX_RESULT_BYTES).min(line.len());
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    if char_offset > 0 {
        writeln!(
            out,
            "[Line {number}, starting at character offset {char_offset}.]"
        )
        .expect("a string write cannot fail");
    }
    writeln!(out, "{number:>6}\t{}", &line[start..end]).expect("a string write cannot fail");
    if end < line.len() {
        let next = char_offset
            .saturating_add(u64::try_from(line[start..end].chars().count()).unwrap_or(u64::MAX));
        writeln!(out, "[Line {number} was truncated; continue this line with offset {number}, limit 1, char_offset {next}. For later lines, use offset {}.]", number + 1).expect("a string write cannot fail");
    } else if more_lines {
        writeln!(
            out,
            "[More lines available; continue with offset {}.]",
            number + 1
        )
        .expect("a string write cannot fail");
    }
    Ok(())
}
