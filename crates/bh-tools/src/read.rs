use std::{fmt::Write as _, path::Path};

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{
    ToolContext,
    cache::{self, Lookup, REPEATED_RANGE_NOTE},
    content_digest,
    guard::{ToolError, resolve},
    note_digest, number_arg, relative, string_arg,
};

const MAX_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_LINES: u64 = 2000;
const MAX_LINES: u64 = 2000;
const MAX_RESULT_BYTES: usize = crate::READ_CAP_BYTES - 512;

pub fn read(
    context: &ToolContext<'_>,
    args: &Value,
    track_ranges: bool,
) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    crate::ignore_file::refuse(context.root, &path)?;
    let name = relative(context.root, &path);
    read_path(
        context,
        Some(context.root),
        &path,
        &name,
        args,
        track_ranges,
    )
}

pub fn read_external(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let raw = string_arg(args, "path")?;
    let path = crate::guard::external(&raw)?;
    let name = path.display().to_string();
    read_path(context, None, &path, &name, args, true)
}

fn other_encoding(
    bytes: &[u8],
    path: &Path,
    name: &str,
) -> Result<(String, &'static str), ToolError> {
    let wide = match bytes {
        [0xff, 0xfe, ..] => Some(encoding_rs::UTF_16LE),
        [0xfe, 0xff, ..] => Some(encoding_rs::UTF_16BE),
        _ => None,
    };
    if let Some(encoding) = wide {
        return Ok((encoding.decode(bytes).0.into_owned(), encoding.name()));
    }
    let extension = path
        .extension()
        .map_or_default(|part| part.to_string_lossy().to_ascii_lowercase());
    let better = match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "mp4" | "webm" | "mp3"
        | "wav" | "ogg" => "look at it with media, action view",
        "pdf" => "read it with read_document",
        "xlsx" | "xls" | "docx" | "pptx" => "read it with office_file",
        "sqlite" | "sqlite3" | "db" => "query it with database, action sqlite_query",
        "zip" | "jar" | "apk" | "whl" => "list it with file_peek, action archive",
        _ => "inspect it with file_peek, action identify or strings",
    };
    if bytes.iter().take(8_000).any(|byte| *byte == 0) || !better.starts_with("inspect") {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("{name} is not a text file; {better}"),
        ));
    }
    let encoding = encoding_rs::WINDOWS_1254;
    Ok((
        encoding.decode(bytes).0.into_owned(),
        "not UTF-8, probably windows-1254",
    ))
}

fn numbered(text: &str, args: &Value) -> Result<String, ToolError> {
    let offset = usize::try_from(number_arg(args, "offset")?.unwrap_or(1).max(1)).unwrap_or(1);
    let limit = number_arg(args, "limit")?
        .unwrap_or(DEFAULT_LINES)
        .clamp(1, MAX_LINES);
    let limit = usize::try_from(limit).unwrap_or(1);
    let total = text.lines().count();
    let mut shown = String::new();
    for (index, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let line: String = line.chars().take(2_000).collect();
        let _ = writeln!(shown, "{}\t{line}", index + 1);
        if shown.len() > 100_000 {
            break;
        }
    }
    if total > offset - 1 + limit {
        let _ = write!(shown, "[{total} lines in total; use offset to read on]");
    }
    Ok(shown)
}

fn read_path(
    context: &ToolContext<'_>,
    root: Option<&Path>,
    path: &Path,
    name: &str,
    args: &Value,
    track_ranges: bool,
) -> Result<String, ToolError> {
    let metadata =
        std::fs::metadata(path).map_err(|error| read_failure(root, name, path, &error))?;
    if metadata.is_dir() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is a folder; list it with directory, action list"),
        ));
    }
    if !metadata.is_file() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is not a file (tried {})", path.display()),
        ));
    }
    if metadata.len() > MAX_BYTES {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is larger than 10 MB"),
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| read_failure(root, name, path, &error))?;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let (text, encoding) = other_encoding(error.as_bytes(), path, name)?;
            return Ok(format!(
                "[{name} is {encoding}, shown as text. The editing tools only change UTF-8 files.]\n{}",
                numbered(&text, args)?
            ));
        }
    };
    let digest = content_digest(&text);
    let offset = number_arg(args, "offset")?.unwrap_or(1).max(1);
    let char_offset = number_arg(args, "char_offset")?.unwrap_or(0);
    let requested_limit = number_arg(args, "limit")?;
    if requested_limit.is_some_and(|limit| limit > MAX_LINES) {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("limit must be at most {MAX_LINES}"),
        ));
    }
    let limit = requested_limit
        .unwrap_or(if char_offset > 0 { 1 } else { DEFAULT_LINES })
        .clamp(1, MAX_LINES);
    if char_offset > 0 && limit != 1 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "char_offset requires limit 1",
        ));
    }
    let total = u64::try_from(text.lines().count()).unwrap_or(u64::MAX);
    let mut window = Window {
        offset,
        limit,
        head: None,
        tail: None,
    };
    if track_ranges && char_offset == 0 && offset <= total {
        let end = offset.saturating_add(limit - 1).min(total);
        match cache::lookup(context.scope, path, digest, offset, end) {
            Lookup::Known => {
                note_digest(context.scope, path, digest, text.len(), false);
                return Ok(format!(
                    "{name} lines {offset}-{end} are unchanged since you read them earlier in this conversation; that earlier output is still current, so use it instead of reading again."
                ));
            }
            Lookup::Gap { first, last } => {
                window = Window {
                    offset: first,
                    limit: last - first + 1,
                    head: (first > offset).then(|| (offset, first - 1)),
                    tail: (last < end).then(|| (last + 1, end)),
                };
            }
        }
    }
    let rendered = render(
        context,
        path,
        digest,
        &text,
        &window,
        char_offset,
        track_ranges,
    )?;
    match rendered {
        Some(rendered) => {
            note_digest(context.scope, path, digest, text.len(), false);
            Ok(rendered)
        }
        None if total == 0 => {
            note_digest(context.scope, path, digest, text.len(), false);
            Ok(format!("{name} is empty"))
        }
        None => Ok(format!(
            "{name} has {total} lines; offset {offset} is past the end"
        )),
    }
}

fn read_failure(root: Option<&Path>, name: &str, path: &Path, error: &std::io::Error) -> ToolError {
    let message = match error.kind() {
        std::io::ErrorKind::NotFound => format!(
            "{name} was not found (tried {}){}",
            path.display(),
            crate::suggest::missing_file(root, path)
        ),
        std::io::ErrorKind::PermissionDenied => format!(
            "{name} cannot be read because permission was denied (tried {})",
            path.display()
        ),
        _ => format!("{name} cannot be read (tried {}): {error}", path.display()),
    };
    ToolError::new(ErrorCode::InvalidRequest, message)
}

fn render(
    context: &ToolContext<'_>,
    path: &Path,
    digest: [u8; 32],
    text: &str,
    window: &Window,
    char_offset: u64,
    track_ranges: bool,
) -> Result<Option<String>, ToolError> {
    let mut out = String::new();
    if let Some((from, to)) = window.head {
        write_repeat_note(&mut out, from, to);
    }
    let mut shown = 0_u64;
    let mut whole_lines: Option<(u64, u64)> = None;
    for (index, line) in text.lines().enumerate() {
        let number = u64::try_from(index).unwrap_or(u64::MAX) + 1;
        if number < window.offset {
            continue;
        }
        let over_budget = shown > 0 && out.len().saturating_add(line.len()) > MAX_RESULT_BYTES;
        if shown >= window.limit || over_budget {
            if over_budget || window.tail.is_none() {
                writeln!(
                    out,
                    "[More lines available; continue with offset {number}.]"
                )
                .expect("a string write cannot fail");
            }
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
        whole_lines = Some(whole_lines.map_or((number, number), |(first, _)| (first, number)));
    }
    if shown == 0 {
        return Ok(None);
    }
    if track_ranges && let Some((first, last)) = whole_lines {
        cache::record(context.scope, path, digest, first, last);
    }
    if let Some((from, to)) = window.tail
        && whole_lines.is_some_and(|(_, last)| last + 1 == from)
    {
        write_repeat_note(&mut out, from, to);
    }
    Ok(Some(out))
}

struct Window {
    offset: u64,
    limit: u64,
    head: Option<(u64, u64)>,
    tail: Option<(u64, u64)>,
}

fn write_repeat_note(out: &mut String, from: u64, to: u64) {
    writeln!(out, "[Lines {from}-{to} {REPEATED_RANGE_NOTE}.]")
        .expect("a string write cannot fail");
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
