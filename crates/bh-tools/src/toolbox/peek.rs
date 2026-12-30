use std::{
    fmt::Write as _,
    io::{Read, Seek, SeekFrom},
};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, clip, count, existing, extension, failed, files::kind,
    invalid, limit, name_of, numbers, read_bytes, read_text, report, size, tool,
};
use crate::string_arg;

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "file_peek" "tail", "Read the last lines of a file of any size, such as a log.", "path* s File; lines i Lines, default 100, at most 1000", Run::Local(tail)),
    tool!(Read "file_peek" "hex", "Show bytes of a file as hex and text.", "path* s File; offset i First byte; length i Bytes, default 256, at most 4096", Run::Local(hex)),
    tool!(Read "file_peek" "strings", "Pull readable text out of a binary file.", "path* s File; min_length i Shortest text, default 6; contains s Only text with this word; limit i Most rows, default 100", Run::Local(texts)),
    tool!(Read "file_peek" "identify", "Tell what a file really is, with its size, encoding, line endings and how random its bytes are.", "path* s File", Run::Local(identify)),
    tool!(Read "file_peek" "compare_text", "Show a line-by-line diff of two text files.", "path* s Old file; other* s New file", Run::Local(diff)),
    tool!(Read "file_peek" "lines", "Read several separate line numbers of one file in a single call.", "path* s File; numbers* f Line numbers; around i Lines to show around each, default 2", Run::Local(lines)),
    tool!(Read "file_peek" "archive", "List the contents of a ZIP, JAR, APK, DOCX or similar archive without unpacking it.", "path* s Archive; contains s Only names with this text; limit i Most rows, default 200", Run::Local(archive)),
    tool!(Read "file_peek" "archive_file", "Read one text file inside a ZIP-type archive.", "path* s Archive; name* s Name inside the archive", Run::Local(archived)),
    tool!(Read "file_peek" "image", "Show image size, colour type and transparency without loading it into the chat.", "path* s Image", Run::Local(image)),
];

fn is_wide(file: &mut std::fs::File) -> bool {
    let mut mark = [0; 2];
    file.seek(SeekFrom::Start(0)).is_ok()
        && file.read_exact(&mut mark).is_ok()
        && matches!(mark, [0xff, 0xfe] | [0xfe, 0xff])
}

fn tail(context: &ToolContext<'_>, args: &Value) -> Outcome {
    const BLOCK: u64 = 64 * 1024;
    let path = existing(context, args, "path")?;
    let wanted = count(args, "lines", 100)?.clamp(1, 1000);
    let mut file = std::fs::File::open(&path).map_err(|error| failed(error.to_string()))?;
    let total = file
        .metadata()
        .map_err(|error| failed(error.to_string()))?
        .len();
    let mut start = total;
    let mut data: Vec<u8> = Vec::new();
    while start > 0
        && data.split(|byte| *byte == b'\n').count() <= wanted + 1
        && data.len() < 4 * 1024 * 1024
    {
        let step = BLOCK.min(start);
        start -= step;
        file.seek(SeekFrom::Start(start))
            .map_err(|error| failed(error.to_string()))?;
        let mut block = Vec::new();
        Read::by_ref(&mut file)
            .take(step)
            .read_to_end(&mut block)
            .map_err(|error| failed(error.to_string()))?;
        block.append(&mut data);
        data = block;
    }
    let text = if start == 0 {
        super::wide_text(&data)
    } else if total <= super::MAX_INPUT_BYTES && is_wide(&mut file) {
        Some(read_text(&path)?)
    } else {
        None
    }
    .unwrap_or_else(|| String::from_utf8_lossy(&data).into_owned());
    let mut last: Vec<&str> = text.lines().rev().take(wanted).collect();
    last.reverse();
    Ok(format!(
        "Last {} lines of {}\n{}",
        last.len(),
        size(total),
        last.join("\n")
    ))
}

fn hex(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let offset = crate::number_arg(args, "offset")?.unwrap_or_default();
    let length = count(args, "length", 256)?.clamp(1, 4096);
    let mut file = std::fs::File::open(&path).map_err(|error| failed(error.to_string()))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| failed(error.to_string()))?;
    let mut data = Vec::new();
    file.take(length as u64)
        .read_to_end(&mut data)
        .map_err(|error| failed(error.to_string()))?;
    if data.is_empty() {
        return Err(invalid("the offset is past the end of the file"));
    }
    let mut text = String::new();
    for (index, row) in data.chunks(16).enumerate() {
        let codes: Vec<String> = row.iter().map(|byte| format!("{byte:02x}")).collect();
        let shown: String = row
            .iter()
            .map(|byte| {
                if (0x20..0x7f).contains(byte) {
                    char::from(*byte)
                } else {
                    '.'
                }
            })
            .collect();
        let _ = writeln!(
            text,
            "{:08x}  {:<47}  {shown}",
            offset + index as u64 * 16,
            codes.join(" ")
        );
    }
    Ok(text)
}

fn texts(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let data = read_bytes(&existing(context, args, "path")?)?;
    let shortest = count(args, "min_length", 6)?.clamp(3, 200);
    let needle = args["contains"].as_str().unwrap_or_default().to_lowercase();
    let mut rows = Vec::new();
    let mut take = |start: usize, text: &str| {
        if text.len() >= shortest && text.to_lowercase().contains(&needle) {
            rows.push(format!("{start:08x} {}", clip(text)));
        }
    };
    for step in [1, 2] {
        let mut text = String::new();
        let mut start = 0;
        let mut index = 0;
        while index < data.len() {
            let byte = data[index];
            let wide = step == 1 || data.get(index + 1) == Some(&0);
            if (0x20..0x7f).contains(&byte) && wide {
                if text.is_empty() {
                    start = index;
                }
                text.push(char::from(byte));
                index += step;
            } else {
                take(start, &text);
                text.clear();
                index += 1;
            }
        }
        take(start, &text);
    }
    rows.sort();
    Ok(report("texts with their offset", &rows, limit(args, 100)?))
}

#[allow(clippy::cast_precision_loss)]
fn identify(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let data = read_bytes(&path)?;
    let mut counts = [0_usize; 256];
    for byte in &data {
        counts[usize::from(*byte)] += 1;
    }
    let total = data.len().max(1) as f64;
    let entropy: f64 = counts
        .iter()
        .filter(|times| **times > 0)
        .map(|times| {
            let share = *times as f64 / total;
            -share * share.log2()
        })
        .sum();
    let text = std::str::from_utf8(&data)
        .ok()
        .filter(|_| !data.contains(&0));
    let kind = kind(&data).map_or_else(
        || {
            if text.is_some() {
                "text".to_owned()
            } else {
                "unknown binary data".to_owned()
            }
        },
        |kind| format!("{kind} data"),
    );
    let mut rows = vec![
        format!("{}: {kind}", name_of(context, &path)),
        format!("size {} ({} bytes)", size(data.len() as u64), data.len()),
        format!(
            "{entropy:.2} bits per byte, {}",
            if entropy > 7.5 {
                "compressed or encrypted"
            } else {
                "not compressed"
            }
        ),
    ];
    if let Some(text) = text {
        let windows = text.matches("\r\n").count();
        let lines = text.lines().count();
        rows.push(format!(
            "{lines} lines, {windows} Windows line endings, longest line {} characters",
            text.lines()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or_default()
        ));
        if text.starts_with('\u{feff}') {
            rows.push("starts with a byte order mark".to_owned());
        }
    }
    Ok(rows.join("\n"))
}

fn diff(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let old = read_text(&existing(context, args, "path")?)?;
    let new = read_text(&existing(context, args, "other")?)?;
    if old == new {
        return Ok("The files are identical.".to_owned());
    }
    if old.replace("\r\n", "\n") == new.replace("\r\n", "\n") {
        return Ok("The files differ only in line endings.".to_owned());
    }
    Ok(crate::preview::unified(
        &string_arg(args, "other")?,
        &old,
        &new,
    ))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn lines(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = read_text(&existing(context, args, "path")?)?;
    let around = count(args, "around", 2)?.min(20);
    let all: Vec<&str> = text.lines().collect();
    let mut wanted = std::collections::BTreeSet::new();
    for number in numbers(args, "numbers")?.into_iter().take(100) {
        let line = number.max(1.0) as usize;
        wanted.extend(
            line.saturating_sub(around).max(1)..=line.saturating_add(around).min(all.len()),
        );
    }
    if wanted.is_empty() {
        return Err(invalid(format!("the file has {} lines", all.len())));
    }
    let mut shown = String::new();
    let mut previous = 0;
    for line in wanted {
        if previous != 0 && line != previous + 1 {
            shown.push_str("…\n");
        }
        let _ = writeln!(shown, "{line}: {}", all[line - 1]);
        previous = line;
    }
    Ok(shown)
}

fn opened(
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<zip::ZipArchive<std::fs::File>, crate::guard::ToolError> {
    let path = existing(context, args, "path")?;
    let file = std::fs::File::open(path).map_err(|error| failed(error.to_string()))?;
    zip::ZipArchive::new(file)
        .map_err(|error| invalid(format!("not a readable ZIP archive: {error}")))
}

fn archive(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut archive = opened(context, args)?;
    let needle = args["contains"].as_str().unwrap_or_default();
    let mut rows = Vec::new();
    let mut total = 0;
    for index in 0..archive.len() {
        super::check(context)?;
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| failed(error.to_string()))?;
        total += entry.size();
        let name = entry.name().map_err(|error| failed(error.to_string()))?;
        if name.contains(needle) {
            rows.push(format!(
                "{} (packed {})  {name}",
                size(entry.size()),
                size(entry.compressed_size())
            ));
        }
    }
    Ok(format!(
        "{} unpacked\n{}",
        size(total),
        report("entries", &rows, limit(args, 200)?)
    ))
}

fn archived(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut archive = opened(context, args)?;
    let name = string_arg(args, "name")?;
    let entry = archive
        .by_name(&name)
        .map_err(|error| invalid(format!("{name}: {error}")))?;
    let mut data = Vec::new();
    entry
        .take(super::MAX_SCANNED_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|error| failed(error.to_string()))?;
    if data.len() as u64 > super::MAX_SCANNED_BYTES {
        return Err(invalid("the file inside the archive is larger than 2 MiB"));
    }
    String::from_utf8(data).map_err(|_| invalid(format!("{name} is not UTF-8 text")))
}

fn image(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let bytes = path.metadata().map_or(0, |data| data.len());
    if extension(&path) == "svg" {
        let text = read_text(&path)?;
        let start = text.find("<svg").ok_or_else(|| invalid("no svg element"))?;
        let end = text[start..]
            .find('>')
            .map_or(text.len(), |end| start + end);
        return Ok(format!("SVG, {}\n{}", size(bytes), clip(&text[start..end])));
    }
    let reader = image::ImageReader::open(&path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|error| failed(error.to_string()))?;
    let format = reader.format();
    let decoder = reader
        .into_decoder()
        .map_err(|error| invalid(error.to_string()))?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    let color = image::ImageDecoder::color_type(&decoder);
    Ok(format!(
        "{}, {width} x {height}, {}, {color:?}, {}",
        format.map_or_else(|| "image".to_owned(), |format| format!("{format:?}")),
        size(bytes),
        if color.has_alpha() {
            "can be transparent"
        } else {
            "opaque"
        }
    ))
}
