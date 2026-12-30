use std::fmt::Write as _;
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Seek, Write as _},
    path::Path,
};

use serde_json::Value;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{
    Entry, Outcome, Run, ToolContext, change, clip, count, existing, extension, failed, fixed,
    invalid, limit, name_of, pdf, read_text, report, strings, tables, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

const PART_LIMIT: u64 = 64 * 1024 * 1024;

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "office_file" "sheets", "List the sheets of an Excel workbook with their size and first row.", "path* s .xlsx file", Run::Local(sheets)),
    tool!(Read "office_file" "read_sheet", "Read rows of an Excel sheet as text, with dates readable and formulas on request.", "path* s .xlsx file; sheet s Sheet name, default the first; offset i Rows to skip; limit i Most rows, default 100; formulas b Show formulas instead of their last results", Run::Local(read_sheet)),
    tool!(Write "office_file" "write_sheet", "Write a new Excel workbook from a CSV, TSV or JSONL file or text. Numbers stay numbers.", "from s Table file in the project; text s Table text instead of a file; sheet s Sheet name; to* s New .xlsx file", Run::Local(write_sheet)),
    tool!(Read "office_file" "read_document", "Read a Word document as Markdown: headings, lists, tables, bold and links.", "path* s .docx file; offset i Lines to skip; limit i Most lines, default 400", Run::Local(read_document)),
    tool!(Read "office_file" "read_slides", "Read the text and notes of a PowerPoint file, slide by slide.", "path* s .pptx file", Run::Local(read_slides)),
    tool!(Write "office_file" "write_document", "Write a new Word document from Markdown: headings, lists, tables, bold, italic and code.", "from s Markdown file in the project; text s Markdown instead of a file; to* s New .docx file", Run::Local(write_document)),
    tool!(Write "office_file" "write_pdf", "Write a new PDF from Markdown, with page numbers.", "from s Markdown file in the project; text s Markdown instead of a file; to* s New .pdf file; title s Title kept in the file details", Run::Local(write_pdf)),
];

pub(super) enum Block {
    Heading(usize, String),
    Text(String),
    Item(usize, String, String),
    Code(Vec<String>),
    Table(Vec<Vec<String>>),
    Rule,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

pub(super) fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let mut cells = vec![String::new()];
    let mut letters = line.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\\' if letters.peek() == Some(&'|') => {
                letters.next();
                cells.last_mut().expect("a cell is open").push('|');
            }
            '|' => cells.push(String::new()),
            letter => cells.last_mut().expect("a cell is open").push(letter),
        }
    }
    cells.iter().map(|cell| cell.trim().to_owned()).collect()
}

pub(super) fn blocks(text: &str) -> Vec<Block> {
    let item = fixed(r"^(\s*)([-*+]|\d+[.)])\s+(.*)$");
    let divider = fixed(r"^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$");
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut open = String::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let bare = line.trim();
        let level = bare.chars().take_while(|c| *c == '#').count();
        let heading = (1..=6).contains(&level) && bare[level..].starts_with(' ');
        let fence = bare.starts_with("```");
        let table = bare.contains('|')
            && lines
                .get(index + 1)
                .is_some_and(|next| next.contains('|') && divider.is_match(next));
        let rule = matches!(bare, "---" | "***" | "___");
        let entry = item.captures(line).filter(|_| !rule);
        if (bare.is_empty() || heading || fence || table || rule || entry.is_some())
            && !open.is_empty()
        {
            found.push(Block::Text(std::mem::take(&mut open)));
        }
        index += 1;
        if bare.is_empty() {
            continue;
        }
        if heading {
            found.push(Block::Heading(
                level,
                bare[level..].trim().trim_end_matches('#').trim().to_owned(),
            ));
        } else if fence {
            let start = index;
            while index < lines.len() && !lines[index].trim().starts_with("```") {
                index += 1;
            }
            found.push(Block::Code(
                lines[start..index]
                    .iter()
                    .map(|line| (*line).to_owned())
                    .collect(),
            ));
            index += 1;
        } else if table {
            let mut rows = vec![cells(bare)];
            index += 1;
            while index < lines.len() && lines[index].contains('|') {
                rows.push(cells(lines[index]));
                index += 1;
            }
            found.push(Block::Table(rows));
        } else if rule {
            found.push(Block::Rule);
        } else if let Some(entry) = entry {
            let depth = entry[1].replace('\t', "    ").len() / 2;
            let mark = if entry[2].starts_with(|c: char| c.is_ascii_digit()) {
                entry[2].to_owned()
            } else {
                "•".to_owned()
            };
            found.push(Block::Item(depth.min(6), mark, entry[3].to_owned()));
        } else {
            if !open.is_empty() {
                open.push(' ');
            }
            open.push_str(bare.trim_start_matches("> "));
        }
    }
    if !open.is_empty() {
        found.push(Block::Text(open));
    }
    found
}

pub(super) fn runs(text: &str) -> Vec<(Style, String)> {
    let link = fixed(r"!?\[([^\]]*)\]\(([^)\s]+)[^)]*\)");
    let text = link.replace_all(text, |found: &regex::Captures<'_>| {
        if found[1].is_empty() || found[1] == found[2] {
            found[2].to_owned()
        } else {
            format!("{} ({})", &found[1], &found[2])
        }
    });
    let mut style = Style::default();
    let mut runs = Vec::new();
    let mut open = String::new();
    let mut rest = text.as_ref();
    let mut before = ' ';
    while let Some(letter) = rest.chars().next() {
        let after = |skip: usize| rest[skip..].chars().next().unwrap_or(' ');
        let mut turned = style;
        let mut skip = letter.len_utf8();
        if letter == '`' && (style.code || rest[1..].contains('`')) {
            turned.code = !style.code;
        } else if !style.code && rest.starts_with("**") {
            let opens = !style.bold && !after(2).is_whitespace() && rest[2..].contains("**");
            if opens || style.bold {
                turned.bold = !style.bold;
                skip = 2;
            }
        } else if !style.code && matches!(letter, '*' | '_') {
            let edge = letter == '*' || !before.is_alphanumeric();
            let opens =
                !style.italic && edge && !after(1).is_whitespace() && rest[1..].contains(letter);
            let closes = style.italic
                && !before.is_whitespace()
                && (letter == '*' || !after(1).is_alphanumeric());
            if opens || closes {
                turned.italic = !style.italic;
            }
        }
        if turned == style {
            open.push(letter);
        } else {
            if !open.is_empty() {
                runs.push((style, std::mem::take(&mut open)));
            }
            style = turned;
        }
        before = letter;
        rest = &rest[skip..];
    }
    if !open.is_empty() {
        runs.push((style, open));
    }
    runs
}

fn unescape(text: &str) -> String {
    let entity = fixed(r"&(#x[0-9a-fA-F]+|#\d+|amp|lt|gt|quot|apos);");
    entity
        .replace_all(text, |found: &regex::Captures<'_>| {
            let name = &found[1];
            let code = name
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    name.strip_prefix('#')
                        .and_then(|number| number.parse().ok())
                });
            match name {
                "amp" => "&".to_owned(),
                "lt" => "<".to_owned(),
                "gt" => ">".to_owned(),
                "quot" => "\"".to_owned(),
                "apos" => "'".to_owned(),
                _ => code.and_then(char::from_u32).map_or_default(String::from),
            }
        })
        .into_owned()
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n'))
        .fold(String::with_capacity(text.len()), |mut safe, c| {
            match c {
                '&' => safe.push_str("&amp;"),
                '<' => safe.push_str("&lt;"),
                '>' => safe.push_str("&gt;"),
                '"' => safe.push_str("&quot;"),
                c => safe.push(c),
            }
            safe
        })
}

enum Piece<'a> {
    Open(&'a str, &'a str, bool),
    Close(&'a str),
    Text(&'a str),
}

fn pieces(xml: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = xml;
    std::iter::from_fn(move || {
        loop {
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('<') {
                let end = rest.find('<').unwrap_or(rest.len());
                let text = &rest[..end];
                rest = &rest[end..];
                return Some(Piece::Text(text));
            }
            let end = if rest.starts_with("<!--") {
                rest.find("-->").map(|end| end + 2)
            } else {
                rest.find('>')
            };
            let Some(end) = end else {
                rest = "";
                return None;
            };
            let tag = &rest[1..end];
            rest = &rest[end + 1..];
            if tag.starts_with(['?', '!']) {
                continue;
            }
            if let Some(name) = tag.strip_prefix('/') {
                return Some(Piece::Close(local(name.trim())));
            }
            let empty = tag.ends_with('/');
            let tag = tag.trim_end_matches('/');
            let (name, fields) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
            return Some(Piece::Open(local(name), fields, empty));
        }
    })
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn field(fields: &str, name: &str) -> Option<String> {
    let mut rest = fields;
    while let Some((key, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let mark = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, next) = after[1..].split_once(mark)?;
        if key.trim() == name {
            return Some(unescape(value));
        }
        rest = next;
    }
    None
}

type Book = ZipArchive<Cursor<Vec<u8>>>;

fn open(context: &ToolContext<'_>, args: &Value, wanted: &str) -> Result<Book, ToolError> {
    let path = existing(context, args, "path")?;
    let kind = extension(&path);
    if kind != wanted {
        let old = matches!(kind.as_str(), "xls" | "doc" | "ppt");
        return Err(invalid(if old {
            format!("old .{kind} files are not supported; save it as .{wanted} first")
        } else {
            format!("a .{wanted} file is needed")
        }));
    }
    let bytes = super::read_bytes(&path)?;
    ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| invalid("the file is damaged or protected with a password"))
}

fn part(book: &mut Book, name: &str) -> Result<Option<String>, ToolError> {
    let Ok(file) = book.by_name(name.trim_start_matches('/')) else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(PART_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| failed(error.to_string()))?;
    if bytes.len() as u64 > PART_LIMIT {
        return Err(invalid("a part of the file is larger than 64 MiB"));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn relations(book: &mut Book, name: &str) -> Result<BTreeMap<String, String>, ToolError> {
    Ok(part(book, name)?.map_or_default(|xml| {
        pieces(&xml)
            .filter_map(|piece| match piece {
                Piece::Open("Relationship", fields, _) => {
                    Some((field(fields, "Id")?, field(fields, "Target")?))
                }
                _ => None,
            })
            .collect()
    }))
}

struct Workbook {
    book: Book,
    sheets: Vec<(String, String)>,
    shared: Vec<String>,
    dates: Vec<bool>,
    late: bool,
}

fn is_date(format: u32, custom: &BTreeMap<u32, String>) -> bool {
    if matches!(format, 14..=22 | 45..=47) {
        return true;
    }
    custom.get(&format).is_some_and(|code| {
        let bare = fixed(r#""[^"]*"|\\.|\[[^\]]*\]"#).replace_all(code, "");
        bare.to_ascii_lowercase().contains(['y', 'd', 'h', 's'])
    })
}

fn date_styles(xml: &str) -> Vec<bool> {
    let mut custom = BTreeMap::new();
    let mut found = Vec::new();
    let mut inside = false;
    for piece in pieces(xml) {
        match piece {
            Piece::Open("numFmt", fields, _) => {
                if let (Some(id), Some(code)) = (
                    field(fields, "numFmtId").and_then(|id| id.parse().ok()),
                    field(fields, "formatCode"),
                ) {
                    custom.insert(id, code);
                }
            }
            Piece::Open("cellXfs", _, empty) => inside = !empty,
            Piece::Close("cellXfs") => inside = false,
            Piece::Open("xf", fields, _) if inside => {
                let format = field(fields, "numFmtId").and_then(|id| id.parse().ok());
                found.push(is_date(format.unwrap_or(0), &custom));
            }
            _ => {}
        }
    }
    found
}

fn shared_texts(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = String::new();
    let (mut text, mut sound) = (false, false);
    for piece in pieces(xml) {
        match piece {
            Piece::Open("rPh", _, empty) => sound = !empty,
            Piece::Close("rPh") => sound = false,
            Piece::Open("t", _, empty) => text = !empty,
            Piece::Close("t") => text = false,
            Piece::Text(value) if text && !sound => open.push_str(&unescape(value)),
            Piece::Close("si") => found.push(std::mem::take(&mut open)),
            _ => {}
        }
    }
    found
}

fn workbook(context: &ToolContext<'_>, args: &Value) -> Result<Workbook, ToolError> {
    let mut book = open(context, args, "xlsx")?;
    let main =
        part(&mut book, "xl/workbook.xml")?.ok_or_else(|| invalid("the file holds no workbook"))?;
    let targets = relations(&mut book, "xl/_rels/workbook.xml.rels")?;
    let mut sheets = Vec::new();
    let mut late = false;
    for piece in pieces(&main) {
        match piece {
            Piece::Open("sheet", fields, _) => {
                let target = field(fields, "r:id").and_then(|id| targets.get(&id));
                if let (Some(name), Some(target)) = (field(fields, "name"), target) {
                    let place = target
                        .strip_prefix('/')
                        .map_or_else(|| format!("xl/{target}"), str::to_owned);
                    sheets.push((name, place));
                }
            }
            Piece::Open("workbookPr", fields, _) => {
                late = matches!(field(fields, "date1904").as_deref(), Some("1" | "true"));
            }
            _ => {}
        }
    }
    let shared = part(&mut book, "xl/sharedStrings.xml")?.map_or_default(|xml| shared_texts(&xml));
    let dates = part(&mut book, "xl/styles.xml")?.map_or_default(|xml| date_styles(&xml));
    Ok(Workbook {
        book,
        sheets,
        shared,
        dates,
        late,
    })
}

fn column_number(place: &str) -> Option<usize> {
    let letters: Vec<u8> = place.bytes().take_while(u8::is_ascii_alphabetic).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let number = letters.iter().fold(0, |sum, letter| {
        sum * 26 + usize::from(letter.to_ascii_uppercase() - b'A') + 1
    });
    Some(number - 1)
}

fn column_name(mut column: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + u8::try_from(column % 26).unwrap_or_default());
        if column < 26 {
            break;
        }
        column = column / 26 - 1;
    }
    name.reverse();
    String::from_utf8(name).unwrap_or_default()
}

#[allow(clippy::cast_possible_truncation)]
fn day_text(serial: f64, late: bool) -> Option<String> {
    if !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let seconds = (serial * 86_400.0).round() as i64;
    let clock = seconds.rem_euclid(86_400);
    let days = seconds.div_euclid(86_400);
    let time = format!(
        "{:02}:{:02}:{:02}",
        clock / 3_600,
        clock / 60 % 60,
        clock % 60
    );
    if days == 0 && !late {
        return Some(time);
    }
    let start = if late { 24_107 } else { 25_569 };
    let shift = i64::from(!late && days < 60);
    let (year, month, day) = super::calendar::civil(days + shift - start);
    let date = format!("{year:04}-{month:02}-{day:02}");
    Some(if clock == 0 {
        date
    } else {
        format!("{date} {time}")
    })
}

type Rows = Vec<(usize, Vec<String>)>;

impl Workbook {
    fn place(&self, wanted: Option<&str>) -> Result<(String, String), ToolError> {
        let found = match wanted {
            None => self.sheets.first(),
            Some(wanted) => self
                .sheets
                .iter()
                .find(|(name, _)| crate::finder::fold(name) == crate::finder::fold(wanted)),
        };
        found.cloned().ok_or_else(|| {
            let names: Vec<&str> = self.sheets.iter().map(|(name, _)| name.as_str()).collect();
            invalid(format!(
                "no such sheet; the sheets are {}",
                names.join(", ")
            ))
        })
    }

    fn value(&self, kind: &str, style: usize, raw: &str) -> String {
        match kind {
            "s" => raw
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|index| self.shared.get(index).cloned())
                .unwrap_or_default(),
            "b" => if raw.trim() == "1" { "TRUE" } else { "FALSE" }.to_owned(),
            "str" | "inlineStr" | "e" | "d" => unescape(raw),
            _ => {
                let date = self.dates.get(style).copied().unwrap_or(false);
                raw.trim().parse::<f64>().ok().map_or_else(
                    || raw.to_owned(),
                    |number| {
                        date.then(|| day_text(number, self.late))
                            .flatten()
                            .unwrap_or_else(|| number.to_string())
                    },
                )
            }
        }
    }

    fn rows(&mut self, place: &str, formulas: bool) -> Result<Rows, ToolError> {
        let xml = part(&mut self.book, place)?.ok_or_else(|| invalid("the sheet is missing"))?;
        let mut rows: Rows = Vec::new();
        let mut row: Vec<String> = Vec::new();
        let mut number = 0;
        let (mut column, mut kind, mut style) = (0, String::new(), 0);
        let (mut value, mut formula) = (String::new(), String::new());
        let mut inside = "";
        for piece in pieces(&xml) {
            match piece {
                Piece::Open("row", fields, _) => {
                    number = field(fields, "r")
                        .and_then(|number| number.parse().ok())
                        .unwrap_or(number + 1);
                    row.clear();
                    column = 0;
                }
                Piece::Open("c", fields, _) => {
                    column = field(fields, "r")
                        .and_then(|place| column_number(&place))
                        .unwrap_or(row.len());
                    kind = field(fields, "t").unwrap_or_default();
                    style = field(fields, "s")
                        .and_then(|style| style.parse().ok())
                        .unwrap_or(0);
                    value.clear();
                    formula.clear();
                }
                Piece::Open(name @ ("v" | "t" | "f"), _, empty) => {
                    inside = if empty { "" } else { name }
                }
                Piece::Close("v" | "t" | "f") => inside = "",
                Piece::Text(text) if inside == "f" => formula.push_str(text),
                Piece::Text(text) if !inside.is_empty() => value.push_str(text),
                Piece::Close("c") => {
                    let shown = if formulas && !formula.is_empty() {
                        format!("={}", unescape(&formula))
                    } else {
                        self.value(&kind, style, &value)
                    };
                    if !shown.is_empty() && column < 16_384 {
                        if row.len() <= column {
                            row.resize(column + 1, String::new());
                        }
                        row[column] = shown;
                    }
                }
                Piece::Close("row") if !row.is_empty() => {
                    rows.push((number, std::mem::take(&mut row)));
                }
                Piece::Close("sheetData") => break,
                _ => {}
            }
        }
        Ok(rows)
    }
}

fn shown_row(row: &[String]) -> String {
    row.iter()
        .map(|cell| clip(&cell.replace(['\r', '\n'], " ")))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn sheets(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut found = workbook(context, args)?;
    let mut rows = Vec::new();
    for (name, place) in found.sheets.clone() {
        super::check(context)?;
        let filled = found.rows(&place, false).unwrap_or_default();
        let wide = filled.iter().map(|(_, row)| row.len()).max().unwrap_or(0);
        rows.push(format!(
            "{name}: {} filled rows, columns A to {}\n  {}",
            filled.len(),
            column_name(wide.saturating_sub(1)),
            filled.first().map_or_default(|(_, row)| shown_row(row))
        ));
    }
    Ok(report("sheets", &rows, 200))
}

fn read_sheet(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut found = workbook(context, args)?;
    let (name, place) = found.place(optional_string(args, "sheet")?.as_deref())?;
    let rows = found.rows(&place, crate::flag_arg(args, "formulas"))?;
    let skip = count(args, "offset", 0)?;
    let most = limit(args, 100)?;
    let mut text = format!("{name}, {} filled rows", rows.len());
    for (number, row) in rows.iter().skip(skip).take(most) {
        let _ = write!(text, "\n{number}: {}", shown_row(row));
    }
    if rows.len() > skip.saturating_add(most) {
        let _ = write!(text, "\n… more rows; continue with offset {}", skip + most);
    }
    Ok(text)
}

fn source(context: &ToolContext<'_>, args: &Value) -> Result<(String, String), ToolError> {
    match (args["text"].as_str(), args["from"].as_str()) {
        (Some(text), None) => Ok((text.to_owned(), String::new())),
        (None, Some(_)) => {
            let path = existing(context, args, "from")?;
            Ok((read_text(&path)?, extension(&path)))
        }
        _ => Err(invalid("give either from or text")),
    }
}

fn target(context: &ToolContext<'_>, args: &Value, kind: &str) -> Result<(), ToolError> {
    if extension(Path::new(&string_arg(args, "to")?)) == kind {
        crate::guard::resolve(context.root, &string_arg(args, "to")?).map(drop)
    } else {
        Err(invalid(format!("to must end in .{kind}")))
    }
}

fn store(context: &ToolContext<'_>, args: &Value, bytes: &[u8]) -> Outcome {
    let to = change::fresh(context, args, false)?;
    std::fs::write(&to, bytes).map_err(|error| failed(error.to_string()))?;
    crate::cache::invalidate(&to);
    Ok(format!("Wrote {}", name_of(context, &to)))
}

fn packed(parts: &[(&str, String)]) -> Result<Vec<u8>, ToolError> {
    fn write<W: std::io::Write + Seek>(
        archive: &mut ZipWriter<W>,
        parts: &[(&str, String)],
    ) -> zip::result::ZipResult<()> {
        for (name, text) in parts {
            archive.start_file(*name, SimpleFileOptions::default())?;
            archive.write_all(text.as_bytes())?;
        }
        Ok(())
    }
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    write(&mut archive, parts)
        .and_then(|()| archive.finish())
        .map(Cursor::into_inner)
        .map_err(|error| failed(error.to_string()))
}

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const LINKS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn is_number(cell: &str) -> bool {
    let bare = cell.strip_prefix('-').unwrap_or(cell);
    let padded = bare.len() > 1 && bare.starts_with('0') && !bare.starts_with("0.");
    let digits = bare.chars().filter(char::is_ascii_digit).count();
    !padded
        && (1..=15).contains(&digits)
        && bare.chars().all(|c| c.is_ascii_digit() || c == '.')
        && bare.starts_with(|c: char| c.is_ascii_digit())
        && bare.ends_with(|c: char| c.is_ascii_digit())
        && cell.parse::<f64>().is_ok()
}

fn sheet_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\') {
                ' '
            } else {
                c
            }
        })
        .take(31)
        .collect();
    let name = name.trim().trim_matches('\'');
    if name.is_empty() {
        "Sheet1".to_owned()
    } else {
        name.to_owned()
    }
}

fn sheet_xml(rows: &[Vec<String>]) -> String {
    let mut text = format!(
        "{HEAD}<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>"
    );
    let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
    if wide > 0 {
        text.push_str("<cols>");
        for column in 0..wide {
            let width = rows
                .iter()
                .take(200)
                .filter_map(|row| row.get(column))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(8)
                .clamp(8, 60);
            let _ = write!(
                text,
                "<col min=\"{0}\" max=\"{0}\" width=\"{1}\" customWidth=\"1\"/>",
                column + 1,
                width + 2
            );
        }
        text.push_str("</cols>");
    }
    text.push_str("<sheetData>");
    for (index, row) in rows.iter().enumerate() {
        let _ = write!(text, "<row r=\"{}\">", index + 1);
        for (column, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.is_empty()) {
            let place = format!("{}{}", column_name(column), index + 1);
            let style = if index == 0 { " s=\"1\"" } else { "" };
            if index > 0 && is_number(cell) {
                let _ = write!(text, "<c r=\"{place}\"{style}><v>{cell}</v></c>");
            } else {
                let _ = write!(
                    text,
                    "<c r=\"{place}\"{style} t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                    escape(cell)
                );
            }
        }
        text.push_str("</row>");
    }
    text.push_str("</sheetData></worksheet>");
    text
}

fn write_sheet(context: &ToolContext<'_>, args: &Value) -> Outcome {
    target(context, args, "xlsx")?;
    let (text, kind) = source(context, args)?;
    let rows = tables::rows(&text, &kind)?;
    if rows.len() > 1_048_576 || rows.iter().any(|row| row.len() > 16_384) {
        return Err(invalid("the table does not fit in one Excel sheet"));
    }
    if rows
        .iter()
        .flatten()
        .any(|cell| cell.chars().count() > 32_767)
    {
        return Err(invalid(
            "a cell is longer than the 32767 characters Excel allows",
        ));
    }
    let name = sheet_name(&optional_string(args, "sheet")?.unwrap_or_default());
    let main = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    let parts = [
        (
            "[Content_Types].xml",
            format!(
                "{HEAD}<Types xmlns=\"{TYPES}\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"{main}.sheet.main+xml\"/><Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"{main}.worksheet+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"{main}.styles+xml\"/></Types>"
            ),
        ),
        (
            "_rels/.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{LINKS}\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
            ),
        ),
        (
            "xl/workbook.xml",
            format!(
                "{HEAD}<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"{OFFICE}\"><sheets><sheet name=\"{}\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>",
                escape(&name)
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{LINKS}\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/worksheet\" Target=\"worksheets/sheet1.xml\"/><Relationship Id=\"rId2\" Type=\"{OFFICE}/styles\" Target=\"styles.xml\"/></Relationships>"
            ),
        ),
        (
            "xl/styles.xml",
            format!(
                "{HEAD}<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font><font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"2\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/></cellXfs></styleSheet>"
            ),
        ),
        ("xl/worksheets/sheet1.xml", sheet_xml(&rows)),
    ];
    let done = store(context, args, &packed(&parts)?)?;
    Ok(format!("{done} with {} rows", rows.len()))
}

#[derive(Default)]
struct Document {
    text: String,
    line: String,
    style: String,
    list: Option<usize>,
    bold: bool,
    cell: Option<String>,
    row: Vec<String>,
    rows: usize,
}

impl Document {
    fn say(&mut self, text: &str) {
        if self.bold && self.cell.is_none() && self.level() == 0 && !text.trim().is_empty() {
            let _ = write!(self.line, "**{text}**");
        } else {
            self.line.push_str(text);
        }
    }

    fn level(&self) -> usize {
        let style = self.style.to_ascii_lowercase();
        if style == "title" {
            return 1;
        }
        ["heading", "balk", "berschrift", "titre"]
            .iter()
            .find_map(|name| style.split_once(name))
            .and_then(|(_, rest)| rest.trim().parse::<usize>().ok())
            .map_or(0, |level| level.clamp(1, 6))
    }

    fn end_paragraph(&mut self) {
        let line = std::mem::take(&mut self.line).replace("****", "");
        let line = line.trim_end();
        if let Some(cell) = &mut self.cell {
            if !cell.is_empty() && !line.is_empty() {
                cell.push(' ');
            }
            cell.push_str(line);
        } else if !line.is_empty() {
            match (self.level(), self.list) {
                (level @ 1.., _) => {
                    let _ = writeln!(self.text, "\n{} {line}\n", "#".repeat(level));
                }
                (_, Some(depth)) => {
                    let _ = writeln!(self.text, "{}- {line}", "  ".repeat(depth));
                }
                _ => {
                    let _ = writeln!(self.text, "{line}\n");
                }
            }
        }
        self.style.clear();
        self.list = None;
    }
}

fn document_text(xml: &str, links: &BTreeMap<String, String>) -> String {
    let mut found = Document::default();
    let mut inside = false;
    let mut link = None;
    let mut depth = 0;
    for piece in pieces(xml) {
        match piece {
            Piece::Open("pStyle", fields, _) => {
                found.style = field(fields, "w:val").unwrap_or_default();
            }
            Piece::Open("ilvl", fields, _) => {
                found.list = field(fields, "w:val").and_then(|level| level.parse().ok());
            }
            Piece::Open("numPr", ..) => found.list = Some(0),
            Piece::Open("r", ..) => found.bold = false,
            Piece::Open("b", fields, _) => {
                found.bold = !matches!(field(fields, "w:val").as_deref(), Some("0" | "false"));
            }
            Piece::Open("t", _, empty) => inside = !empty,
            Piece::Close("t") => inside = false,
            Piece::Text(text) if inside => found.say(&unescape(text)),
            Piece::Open("tab", _, true) if !found.line.is_empty() => found.line.push('\t'),
            Piece::Open("br" | "cr", ..) => found.line.push('\n'),
            Piece::Open("hyperlink", fields, false) => {
                link = field(fields, "r:id").and_then(|id| links.get(&id).cloned());
            }
            Piece::Close("hyperlink") => {
                if let Some(link) = link.take() {
                    let _ = write!(found.line, " ({link})");
                }
            }
            Piece::Close("p") => found.end_paragraph(),
            Piece::Open("tbl", _, false) => {
                depth += 1;
                found.rows = 0;
            }
            Piece::Close("tbl") => {
                depth -= 1;
                if depth == 0 {
                    found.text.push('\n');
                }
            }
            Piece::Open("tc", _, false) if depth == 1 => found.cell = Some(String::new()),
            Piece::Close("tc") if depth == 1 => {
                let cell = found.cell.take().unwrap_or_default();
                found.row.push(cell.replace('|', "\\|").replace('\n', " "));
            }
            Piece::Close("tr") if depth == 1 => {
                let row = std::mem::take(&mut found.row);
                let _ = writeln!(found.text, "| {} |", row.join(" | "));
                if found.rows == 0 {
                    let _ = writeln!(found.text, "|{}", " --- |".repeat(row.len()));
                }
                found.rows += 1;
            }
            _ => {}
        }
    }
    found.text.trim().to_owned()
}

fn paged(text: &str, args: &Value) -> Outcome {
    let lines: Vec<&str> = text.lines().collect();
    let skip = count(args, "offset", 0)?;
    let most = count(args, "limit", 400)?.clamp(1, 2_000);
    let mut shown = lines
        .iter()
        .skip(skip)
        .take(most)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > skip.saturating_add(most) {
        let _ = write!(
            shown,
            "\n… {} lines in all; continue with offset {}",
            lines.len(),
            skip + most
        );
    }
    Ok(if shown.trim().is_empty() {
        "There is no text here.".to_owned()
    } else {
        shown
    })
}

fn read_document(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut book = open(context, args, "docx")?;
    let xml = part(&mut book, "word/document.xml")?
        .ok_or_else(|| invalid("the file holds no document"))?;
    let links = relations(&mut book, "word/_rels/document.xml.rels")?;
    let mut text = document_text(&xml, &links);
    for (title, name) in [
        ("Footnotes", "word/footnotes.xml"),
        ("Comments", "word/comments.xml"),
    ] {
        let more = part(&mut book, name)?.map_or_default(|xml| document_text(&xml, &links));
        if !more.is_empty() {
            let _ = write!(text, "\n\n# {title}\n\n{more}");
        }
    }
    paged(&text, args)
}

fn slide_lines(xml: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut inside = false;
    for piece in pieces(xml) {
        match piece {
            Piece::Open("t", _, empty) => inside = !empty,
            Piece::Close("t") => inside = false,
            Piece::Text(text) if inside => line.push_str(&unescape(text)),
            Piece::Close("p") => lines.push(std::mem::take(&mut line)),
            _ => {}
        }
    }
    lines.retain(|line| !line.trim().is_empty());
    lines
}

fn read_slides(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut book = open(context, args, "pptx")?;
    let main = part(&mut book, "ppt/presentation.xml")?
        .ok_or_else(|| invalid("the file holds no slides"))?;
    let targets = relations(&mut book, "ppt/_rels/presentation.xml.rels")?;
    let order: Vec<String> = pieces(&main)
        .filter_map(|piece| match piece {
            Piece::Open("sldId", fields, _) => targets.get(&field(fields, "r:id")?).cloned(),
            _ => None,
        })
        .collect();
    let mut rows = Vec::new();
    for (index, target) in order.iter().enumerate() {
        super::check(context)?;
        let name = target.trim_start_matches("/ppt/");
        let lines =
            part(&mut book, &format!("ppt/{name}"))?.map_or_default(|xml| slide_lines(&xml));
        let mut row = format!("\nSlide {}\n{}", index + 1, lines.join("\n"));
        let file = name.rsplit('/').next().unwrap_or(name);
        let around = relations(&mut book, &format!("ppt/slides/_rels/{file}.rels"))?;
        if let Some(notes) = around.values().find(|target| target.contains("notesSlide")) {
            let notes = notes.trim_start_matches("../").trim_start_matches("/ppt/");
            let mut lines =
                part(&mut book, &format!("ppt/{notes}"))?.map_or_default(|xml| slide_lines(&xml));
            if lines
                .last()
                .is_some_and(|line| line.trim().parse::<usize>().is_ok())
            {
                lines.pop();
            }
            if !lines.is_empty() {
                let _ = write!(row, "\nNotes: {}", lines.join("\n"));
            }
        }
        rows.push(row);
    }
    Ok(report("slides", &rows, 500))
}

fn word_runs(text: &str, strong: bool) -> String {
    let mut out = String::new();
    for (style, text) in runs(text) {
        out.push_str("<w:r><w:rPr>");
        if style.code {
            out.push_str("<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/>");
        }
        if style.bold || strong {
            out.push_str("<w:b/>");
        }
        if style.italic {
            out.push_str("<w:i/>");
        }
        let _ = write!(
            out,
            "</w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>",
            escape(&text)
        );
    }
    out
}

fn word_table(rows: &[Vec<String>]) -> String {
    let wide = rows.iter().map(Vec::len).max().unwrap_or(1);
    let each = 9_000 / wide.max(1);
    let mut border = String::new();
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        let _ = write!(
            border,
            "<w:{side} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"999999\"/>"
        );
    }
    let mut text = format!(
        "<w:tbl><w:tblPr><w:tblW w:w=\"9000\" w:type=\"dxa\"/><w:tblBorders>{border}</w:tblBorders></w:tblPr><w:tblGrid>{}</w:tblGrid>",
        format!("<w:gridCol w:w=\"{each}\"/>").repeat(wide)
    );
    for (index, row) in rows.iter().enumerate() {
        text.push_str(if index == 0 {
            "<w:tr><w:trPr><w:tblHeader/></w:trPr>"
        } else {
            "<w:tr>"
        });
        for column in 0..wide {
            let cell = row.get(column).map_or("", String::as_str);
            let _ = write!(
                text,
                "<w:tc><w:tcPr><w:tcW w:w=\"{each}\" w:type=\"dxa\"/></w:tcPr><w:p>{}</w:p></w:tc>",
                word_runs(cell, index == 0)
            );
        }
        text.push_str("</w:tr>");
    }
    text + "</w:tbl><w:p/>"
}

fn word_body(blocks: &[Block]) -> String {
    let mut text = String::new();
    for block in blocks {
        match block {
            Block::Heading(level, line) => {
                let _ = write!(text, "<w:p><w:pPr><w:pStyle w:val=\"Heading{level}\"/></w:pPr>{}</w:p>", word_runs(line, false));
            }
            Block::Text(line) => {
                let _ = write!(text, "<w:p><w:pPr><w:spacing w:after=\"160\"/></w:pPr>{}</w:p>", word_runs(line, false));
            }
            Block::Item(depth, mark, line) => {
                let left = 360 * (depth + 1);
                let _ = write!(text, "<w:p><w:pPr><w:tabs><w:tab w:val=\"left\" w:pos=\"{left}\"/></w:tabs><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr><w:r><w:t>{}</w:t></w:r><w:r><w:tab/></w:r>{}</w:p>", escape(mark), word_runs(line, false));
            }
            Block::Code(lines) => {
                for line in lines {
                    let _ = write!(text, "<w:p><w:pPr><w:pStyle w:val=\"Code\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>", escape(line));
                }
                text.push_str("<w:p/>");
            }
            Block::Table(rows) => text.push_str(&word_table(rows)),
            Block::Rule => text.push_str("<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"999999\"/></w:pBdr></w:pPr></w:p>"),
        }
    }
    text
}

fn write_document(context: &ToolContext<'_>, args: &Value) -> Outcome {
    target(context, args, "docx")?;
    let (text, _) = source(context, args)?;
    let space = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let mut headings = String::new();
    for (index, size) in [36, 30, 26, 24, 22, 22].into_iter().enumerate() {
        let _ = write!(
            headings,
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{0}\"><w:name w:val=\"heading {0}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before=\"280\" w:after=\"120\"/><w:outlineLvl w:val=\"{index}\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{size}\"/></w:rPr></w:style>",
            index + 1
        );
    }
    let parts = [
        (
            "[Content_Types].xml",
            format!(
                "{HEAD}<Types xmlns=\"{TYPES}\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"{main}.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"{main}.styles+xml\"/></Types>"
            ),
        ),
        (
            "_rels/.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{LINKS}\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/officeDocument\" Target=\"word/document.xml\"/></Relationships>"
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{LINKS}\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/styles\" Target=\"styles.xml\"/></Relationships>"
            ),
        ),
        (
            "word/styles.xml",
            format!(
                "{HEAD}<w:styles xmlns:w=\"{space}\"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>{headings}<w:style w:type=\"paragraph\" w:styleId=\"Code\"><w:name w:val=\"Code\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/><w:spacing w:after=\"0\"/></w:pPr><w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:sz w:val=\"19\"/></w:rPr></w:style></w:styles>"
            ),
        ),
        (
            "word/document.xml",
            format!(
                "{HEAD}<w:document xmlns:w=\"{space}\"><w:body>{}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>",
                word_body(&blocks(&text))
            ),
        ),
    ];
    store(context, args, &packed(&parts)?)
}

fn write_pdf(context: &ToolContext<'_>, args: &Value) -> Outcome {
    target(context, args, "pdf")?;
    let (text, _) = source(context, args)?;
    let title = strings(args, "title").pop().unwrap_or_default();
    let (bytes, pages) = pdf::render(&blocks(&text), &title)?;
    let done = store(context, args, &bytes)?;
    Ok(format!("{done} with {pages}"))
}

#[cfg(test)]
mod tests {
    use super::{Block, blocks, column_name, column_number, day_text, is_number, runs};

    #[test]
    fn columns_turn_into_letters_and_back() {
        for (number, name) in [(0, "A"), (25, "Z"), (26, "AA"), (701, "ZZ"), (702, "AAA")] {
            assert_eq!(column_name(number), name);
            assert_eq!(column_number(&format!("{name}7")), Some(number));
        }
    }

    #[test]
    fn excel_days_become_dates() {
        assert_eq!(day_text(45_292.0, false).unwrap(), "2024-01-01");
        assert_eq!(day_text(1.0, false).unwrap(), "1900-01-01");
        assert_eq!(day_text(45_292.5, false).unwrap(), "2024-01-01 12:00:00");
        assert_eq!(day_text(0.25, false).unwrap(), "06:00:00");
        assert_eq!(day_text(0.0, true).unwrap(), "1904-01-01");
    }

    #[test]
    fn only_plain_numbers_are_written_as_numbers() {
        for yes in ["0", "-1.5", "0.25", "123456789012345"] {
            assert!(is_number(yes), "{yes}");
        }
        for no in [
            "007",
            "1234567890123456",
            "1e5",
            "+90",
            "",
            ".5",
            "5.",
            "1.2.3",
            "NaN",
        ] {
            assert!(!is_number(no), "{no}");
        }
    }

    #[test]
    fn markdown_is_split_into_blocks_and_styles() {
        let found = blocks(
            "# A\ntext one\ntext two\n- x\n  1. y\n\n|a|b|\n|--|--|\n|1|2|\n```\ncode\n```\n---",
        );
        assert_eq!(found.len(), 7);
        assert!(matches!(&found[1], Block::Text(text) if text == "text one text two"));
        assert!(matches!(&found[3], Block::Item(1, mark, _) if mark == "1."));
        assert!(matches!(&found[4], Block::Table(rows) if rows.len() == 2));
        let texts: Vec<(bool, bool, bool, String)> = runs("a **b** *c* `d*` 2 * 3 snake_case_name")
            .into_iter()
            .map(|(style, text)| (style.bold, style.italic, style.code, text))
            .collect();
        assert_eq!(texts[1], (true, false, false, "b".to_owned()));
        assert_eq!(texts[3], (false, true, false, "c".to_owned()));
        assert_eq!(texts[5], (false, false, true, "d*".to_owned()));
        assert_eq!(texts[6].3, " 2 * 3 snake_case_name");
        assert_eq!(texts.len(), 7);
    }
}
